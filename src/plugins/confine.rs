//! What a plugin that is a program is kept from, on Linux by Landlock: the files of the server, and its memory.
//!
//! Landlock restricts a thread for good, and every process that the thread starts. So a thread is made for each program:
//! it restricts itself, starts the program and ends. Nothing runs between the fork and the start of the program, and no
//! other thread of the server is restricted.
//!
//! Landlock only allows. What a program needs of the system is named here; everything else is refused, the data folder
//! with it, unless that lies within what is allowed: [`Confinement::does_not_cover`] tells.

use std::env;
use std::path::{Path, PathBuf};

/// The programs and the libraries of the system: they are read and run.
const RUN: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/nix/store",
    "/gnu/store",
    "/run/current-system",
];

/// What they read besides: how names are resolved, which certificates are trusted, what time it is, and how the machine
/// does. Nothing of a process is among it.
const READ: &[&str] = &[
    // The libraries, and the settings of interpreters.
    "/etc/ld.so.cache",
    "/etc/ld.so.preload",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ld-musl-x86_64.path",
    "/etc/ld-musl-aarch64.path",
    "/etc/python3",
    "/etc/perl",
    // The names.
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/host.conf",
    "/etc/hostname",
    "/etc/nsswitch.conf",
    "/etc/gai.conf",
    "/etc/services",
    "/etc/protocols",
    "/etc/passwd",
    "/etc/group",
    "/run/systemd/resolve",
    // The certificates and the time.
    "/etc/ssl",
    "/etc/pki",
    "/etc/ca-certificates",
    "/etc/ca-certificates.conf",
    "/etc/crypto-policies",
    "/etc/localtime",
    "/etc/timezone",
    // The machine.
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/sys",
    "/proc/cpuinfo",
    "/proc/diskstats",
    "/proc/filesystems",
    "/proc/loadavg",
    "/proc/mdstat",
    "/proc/meminfo",
    "/proc/partitions",
    "/proc/stat",
    "/proc/sys",
    "/proc/uptime",
    "/proc/version",
];

/// The one thing they write to.
#[cfg(target_os = "linux")]
const WRITE: &str = "/dev/null";

/// How well this system keeps a program from what it is not allowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Whole,
    /// But for this, in a sentence.
    Partly(&'static str),
    /// Not at all, for this reason, in a sentence.
    Not(&'static str),
}

/// What the programs of a folder may read and run.
#[derive(Clone, Debug, Default)]
pub struct Confinement {
    run: Vec<PathBuf>,
    read: Vec<PathBuf>,
}

impl Confinement {
    /// Of the programs of `folder`: it, and what the system needs.
    pub fn of(folder: &Path) -> Self {
        let run = RUN.iter().map(PathBuf::from).chain([folder.to_owned()]);
        let certificates = ["SSL_CERT_FILE", "SSL_CERT_DIR"].into_iter().filter_map(env::var_os);
        let read = READ.iter().map(PathBuf::from).chain(certificates.map(PathBuf::from));
        Self {
            run: run.collect(),
            read: read.collect(),
        }
    }

    /// What allows a program to read `path` after all, as it lies within it.
    pub fn does_not_cover(&self, path: &Path) -> Option<&Path> {
        // Where the links lead, as the kernel sees it.
        let place = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let path = place(path);
        let mut allowed = self.run.iter().chain(&self.read);
        allowed
            .find(|allowed| path.starts_with(place(allowed)))
            .map(PathBuf::as_path)
    }

    /// Restricts the calling thread, for good, to what the program at `program` may do. It is for a thread that starts
    /// the program and ends. A system without Landlock is no error, but one that has it and fails is.
    #[cfg(target_os = "linux")]
    pub fn restrict_this_thread(&self, program: &Path) -> Result<Kept, String> {
        use landlock::{
            ABI, Access, AccessFs, LandlockStatus, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, Scope,
            path_beneath_rules,
        };

        // The newest whose rights are asked for. An older kernel has fewer of them, which `kept` tells.
        const NEWEST: ABI = ABI::V6;
        let restrict = || -> Result<LandlockStatus, RulesetError> {
            let read = AccessFs::ReadFile | AccessFs::ReadDir;
            let status = Ruleset::default()
                .handle_access(AccessFs::from_all(NEWEST))?
                .scope(Scope::from_all(NEWEST))?
                .create()?
                // What is not there is left out.
                .add_rules(path_beneath_rules(&self.run, read | AccessFs::Execute))?
                // It may be a link that leads out of the folder.
                .add_rules(path_beneath_rules([program], read | AccessFs::Execute))?
                .add_rules(path_beneath_rules(&self.read, read))?
                .add_rules(path_beneath_rules(
                    [WRITE],
                    read | AccessFs::WriteFile | AccessFs::Truncate,
                ))?
                .restrict_self()?;
            Ok(status.landlock)
        };
        let kept = match restrict().map_err(|error| format!("it could not be confined: {error}"))? {
            LandlockStatus::Available { effective_abi, .. } if effective_abi < ABI::V3 => {
                Kept::Partly("Linux before 6.2 lets them empty the server's files, though not read or write them.")
            }
            LandlockStatus::Available { effective_abi, .. } if effective_abi < ABI::V6 => {
                Kept::Partly("Linux before 6.12 lets them send signals to the server, and so stop it.")
            }
            LandlockStatus::Available { .. } => Kept::Whole,
            LandlockStatus::NotEnabled => Kept::Not("This Linux has Landlock, but turned off."),
            LandlockStatus::NotImplemented => Kept::Not("This Linux has no Landlock: it came with 5.13."),
        };
        Ok(kept)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn restrict_this_thread(&self, _program: &Path) -> Result<Kept, String> {
        Ok(Kept::Not("Only Linux has Landlock."))
    }

    /// Tries it on a thread that is made for this.
    pub fn tried(&self) -> Result<Kept, String> {
        let confinement = self.clone();
        let trial = move || confinement.restrict_this_thread(Path::new("/bin/sh"));
        let trial = std::thread::Builder::new().name("confined".into()).spawn(trial);
        let ended = trial.map_err(|error| error.to_string())?.join();
        ended.map_err(|_| "it could not be tried".to_owned())?
    }
}

/// Has other processes of the server's user, but not root, refused its memory and its environment, which may hold its
/// secret. It also writes no core dump from then on, and no debugger of that user attaches to it.
pub fn hide_this_process() {
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable) {
        tracing::warn!("other programs of its user can read the environment of this one: {error}");
    }
}

/// Whether this process has the rights of root, which no plugin should have.
pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_folder_within_what_is_allowed_is_told() {
        let folder = tempfile::tempdir().unwrap();
        let (plugins, data) = (folder.path().join("plugins"), folder.path().join("data"));
        std::fs::create_dir_all(plugins.join("data")).unwrap();
        std::fs::create_dir(&data).unwrap();
        let confinement = Confinement::of(&plugins);
        assert_eq!(confinement.does_not_cover(&data), None);
        assert_eq!(
            confinement.does_not_cover(&plugins.join("data")),
            Some(plugins.as_path())
        );
        // A link hides nothing.
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(plugins.join("data"), &link).unwrap();
        assert!(confinement.does_not_cover(&link).is_some());
        assert!(confinement.does_not_cover(Path::new("/usr/share/antilia")).is_some());
        assert!(
            confinement
                .does_not_cover(Path::new("/var/lib/antilia-status"))
                .is_none()
        );
        assert!(
            confinement
                .does_not_cover(Path::new("/etc/antilia-status.conf"))
                .is_none()
        );
    }
}
