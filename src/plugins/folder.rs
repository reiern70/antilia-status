//! The folder that `ANTILIA_PLUGINS` names: its executable files are [programs](crate::plugins::program), and its files
//! `*.wasm` [modules in WebAssembly](crate::plugins::wasm), executable or not. `docs/plugins.md` tells it to whoever
//! puts one there.
//!
//! Only whoever owns the server does that: a file that others may write is refused, and so is a folder.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::process::geteuid;
use tokio::sync::OnceCell;

use crate::plugins::Plugin;
use crate::plugins::confine::Confinement;
use crate::plugins::program;
use crate::plugins::protocol::Secrets;

/// What the ids of the programs and of the modules begin with, so that none takes the place of one of the others, nor of
/// one that is compiled in.
pub const PROGRAM: &str = "program-";
pub const MODULE: &str = "wasm-";

/// The most characters of a file's name without its extension.
const LONGEST_NAME: usize = 60;

/// The plugins of a folder.
#[derive(Default)]
pub struct Folder {
    /// By their ids.
    found: BTreeMap<String, Found>,
    /// Why the folder is not used.
    refused: Option<String>,
    confinement: Arc<Confinement>,
}

/// A plugin, or a file in the folder that cannot be one.
pub struct Found {
    /// Set once it has described itself, or could not be used, for the reason.
    described: OnceCell<Result<Arc<dyn Plugin>, String>>,
    source: Source,
}

enum Source {
    Program(Arc<program::File>),
    Module {
        #[cfg_attr(not(feature = "wasm"), expect(dead_code, reason = "none is run"))]
        id: String,
        path: PathBuf,
    },
}

impl Folder {
    /// Looks for the plugins of `folder`, and runs none. What it does not take is told in the log.
    pub fn of(folder: &Path) -> Self {
        let refused = |why: String| {
            tracing::error!("no plugin of the folder {} is used: {why}", folder.display());
            Self {
                refused: Some(format!("The folder of the plugins is not used: {why}.")),
                ..Self::default()
            }
        };
        let folder = match std::path::absolute(folder).and_then(|folder| {
            fs::read_dir(&folder)?;
            Ok(folder)
        }) {
            Ok(folder) => folder,
            Err(error) => return refused(error.to_string()),
        };
        if let Err(why) = only_owner_writes(&folder) {
            return refused(why);
        }
        let entries = match fs::read_dir(&folder).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
            Ok(entries) => entries,
            Err(error) => return refused(error.to_string()),
        };
        let mut paths: Vec<PathBuf> = entries.iter().map(fs::DirEntry::path).collect();
        paths.sort();
        let confinement = Arc::new(Confinement::of(&folder));
        let mut found: BTreeMap<String, Found> = BTreeMap::new();
        for path in paths {
            let is_hidden = path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
            // Follows a link: what counts is the file it leads to.
            let file = fs::metadata(&path).ok().filter(|file| file.is_file() && !is_hidden);
            // Never run as a program, though it is executable: some systems would.
            let is_module = path.extension().is_some_and(|name| name.eq_ignore_ascii_case("wasm"));
            if !file.is_some_and(|file| is_module || file.mode() & 0o111 != 0) {
                tracing::debug!(
                    "{} is not a plugin: neither an executable file nor a module",
                    path.display()
                );
                continue;
            }
            let Some(name) = name_of(&path) else {
                tracing::error!(
                    "{} is not used as a plugin: its name has something else than letters, digits, - and _ before its \
                     extension, or more than {LONGEST_NAME} of them",
                    path.display()
                );
                continue;
            };
            let id = format!("{}{name}", if is_module { MODULE } else { PROGRAM });
            if let Some(other) = found.get_mut(&id) {
                tracing::error!(
                    "neither {} nor {} is used as a plugin: their names differ in the extension alone",
                    other.source.path().display(),
                    path.display()
                );
                other.described = OnceCell::new_with(Some(Err("two files have its name".into())));
                continue;
            }
            let described = match only_owner_writes(&path) {
                Ok(()) => OnceCell::new(),
                Err(why) => {
                    tracing::error!("{} is not used as a plugin: {why}", path.display());
                    OnceCell::new_with(Some(Err(why)))
                }
            };
            let source = if is_module {
                Source::Module { id: id.clone(), path }
            } else {
                Source::Program(Arc::new(program::File {
                    id: id.clone(),
                    path,
                    confinement: confinement.clone(),
                }))
            };
            found.insert(id, Found { described, source });
        }
        Self {
            found,
            refused: None,
            confinement,
        }
    }

    /// Those there are, by their ids, usable or not.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Found)> {
        self.found.iter().map(|(id, found)| (id.as_str(), found))
    }

    pub fn get(&self, id: &str) -> Option<&Found> {
        self.found.get(id)
    }

    /// What its programs may read and run; `None` when it has none.
    pub fn confinement(&self) -> Option<&Confinement> {
        let mut sources = self.found.values().map(|found| &found.source);
        sources
            .any(|source| matches!(source, Source::Program(_)))
            .then_some(&*self.confinement)
    }

    /// Why the plugin `id` is not there, when it is for the folder.
    pub fn missing(&self, id: &str) -> Option<&str> {
        let is_of_a_folder = id.starts_with(PROGRAM) || id.starts_with(MODULE);
        self.refused.as_deref().filter(|_| is_of_a_folder)
    }
}

impl Found {
    /// The plugin, once it has described itself; or why it cannot be used. `None` until then.
    pub fn known(&self) -> Option<&Result<Arc<dyn Plugin>, String>> {
        self.described.get()
    }

    /// The same, for which it is run, once for all who ask.
    pub async fn describe(&self) -> &Result<Arc<dyn Plugin>, String> {
        self.described
            .get_or_init(async || {
                let plugin = self.source.plugin().await;
                // It may quote the file, and goes to the log and to a page.
                plugin.map_err(|why| Secrets::default().taken_out_of_line(&why))
            })
            .await
    }
}

impl Source {
    fn path(&self) -> &Path {
        match self {
            Self::Program(file) => &file.path,
            Self::Module { path, .. } => path,
        }
    }

    async fn plugin(&self) -> Result<Arc<dyn Plugin>, String> {
        match self {
            Self::Program(file) => Ok(Arc::new(file.plugin().await?)),
            #[cfg(feature = "wasm")]
            Self::Module { id, path } => Ok(Arc::new(crate::plugins::wasm::Wasm::open(id, path).await?)),
            #[cfg(not(feature = "wasm"))]
            Self::Module { .. } => Err("this server was built without the feature “wasm”".into()),
        }
    }
}

/// The name of the plugin at `path`, without its extension.
fn name_of(path: &Path) -> Option<&str> {
    let name = path.file_stem().and_then(OsStr::to_str)?;
    let good = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    (!name.is_empty() && name.len() <= LONGEST_NAME && name.bytes().all(good)).then_some(name)
}

/// Whether nobody but root and the server's user may change what `path` leads to: neither the file, nor a folder on the
/// way to it, where another file could take its place. In a folder with the sticky bit, as `/tmp`, nobody may do that to
/// a file of others.
fn only_owner_writes(path: &Path) -> Result<(), String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    for (depth, part) in path.ancestors().enumerate() {
        let found = fs::metadata(part).map_err(|error| error.to_string())?;
        if found.uid() != 0 && found.uid() != geteuid().as_raw() {
            return Err(format!(
                "{} belongs to another user than root and the server's",
                part.display()
            ));
        }
        let is_shared = depth > 0 && found.mode() & 0o1000 != 0;
        if found.mode() & 0o022 != 0 && !is_shared {
            return Err(format!("others than its owner may write {}", part.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_plain() {
        for (path, name) in [
            ("/a/ping", Some("ping")),
            ("/a/free_space.py", Some("free_space")),
            ("/a/a.b.sh", None),
            ("/a/a b", None),
            ("/a/ñ.sh", None),
        ] {
            assert_eq!(name_of(Path::new(path)), name, "{path}");
        }
        assert_eq!(name_of(Path::new(&"a".repeat(61))), None);
    }

    #[cfg(not(feature = "wasm"))]
    #[tokio::test]
    async fn a_module_that_cannot_run_here_is_told() {
        let folder = tempfile::tempdir().unwrap();
        for (path, mode) in [("", 0o755), ("a.wasm", 0o644)] {
            let path = folder.path().join(path);
            if mode == 0o644 {
                fs::write(&path, "").unwrap();
            }
            fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        }
        let folder = Folder::of(folder.path());
        let why = folder.get("wasm-a").unwrap().describe().await.as_ref().err().unwrap();
        assert!(why.contains("without the feature"), "{why}");
    }
}
