//! What the environment, or a file, configures. Issue #19.
//!
//! A setting is an environment variable, or a line `NAME=value` of the file that `ANTILIA_CONFIG` names; the environment
//! wins, and an empty value is none. `docs/installing.md` tells them all. A setting that cannot be read stops the
//! program as it starts, with an error that names it and never repeats its value, which may be the secret.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use url::{Host, Url};

use crate::checks::reach::Policy;

const CONFIG: &str = "ANTILIA_CONFIG";
const LISTEN: &str = "ANTILIA_LISTEN";
const DATA: &str = "ANTILIA_DATA";
const PUBLIC_URL: &str = "ANTILIA_PUBLIC_URL";
const PROXIES: &str = "ANTILIA_PROXIES";
const ALLOWED_NETWORKS: &str = "ANTILIA_ALLOWED_NETWORKS";
const SECRET: &str = "ANTILIA_SECRET";
const PLUGINS: &str = "ANTILIA_PLUGINS";
const LOG: &str = "ANTILIA_LOG";

/// What a file may set.
const NAMES: [&str; 8] = [
    LISTEN,
    DATA,
    PUBLIC_URL,
    PROXIES,
    ALLOWED_NETWORKS,
    SECRET,
    PLUGINS,
    LOG,
];

/// The longest file read.
const FILE_LIMIT: u64 = 64 * 1024;

/// The most addresses one network of proxies may hold, as many as a `/24`.
const PROXY_NETWORK_BITS: u32 = 8;

/// The program's settings.
#[derive(Clone)]
pub struct Settings {
    /// The address it listens on.
    pub listen: SocketAddr,
    /// The folder of the databases and the secret.
    pub data: PathBuf,
    /// Where the browsers reach it: over HTTPS, or on this machine alone.
    pub public_url: Url,
    /// The proxies whose word is taken for where a request came from. Never empty when the public address is HTTPS.
    pub proxies: Vec<IpAddr>,
    /// Which addresses the checks may reach.
    pub policy: Policy,
    /// The folder of the plugins that are not compiled in; without it there are none.
    pub plugins: Option<PathBuf>,
    /// The file the settings were read from, besides the environment.
    pub file: Option<PathBuf>,
    /// What is logged, as `tracing_subscriber`'s `EnvFilter` reads it.
    pub log: String,
    /// The variables that look like settings and are none.
    pub unknown: Vec<String>,
    secret: Option<[u8; 32]>,
}

impl Settings {
    /// Reads the settings from `environment`, and from the file it names.
    pub fn read(environment: impl IntoIterator<Item = (OsString, OsString)>) -> Result<Self, String> {
        let mut given = BTreeMap::new();
        let mut unknown = Vec::new();
        for (name, value) in environment {
            let Some(name) = name.to_str().filter(|name| name.starts_with("ANTILIA_")) else {
                continue;
            };
            if name != CONFIG && !NAMES.contains(&name) {
                unknown.push(name.to_owned());
                continue;
            }
            let value = value.into_string().map_err(|_| format!("{name}: not UTF-8"))?;
            if !value.trim().is_empty() {
                given.insert(name.to_owned(), value.trim().to_owned());
            }
        }
        let file = given.remove(CONFIG).map(PathBuf::from);
        if let Some(path) = &file {
            let shown = path.display();
            let text = read_file(path).map_err(|error| format!("{CONFIG}: {shown}: {error}"))?;
            for (name, value) in lines(&text).map_err(|error| format!("{CONFIG}: {shown}, {error}"))? {
                given.entry(name).or_insert(value);
            }
        }
        Ok(Self {
            file,
            ..Self::from_values(&given, unknown)?
        })
    }

    fn from_values(given: &BTreeMap<String, String>, unknown: Vec<String>) -> Result<Self, String> {
        let get = |name: &str| given.get(name).map(String::as_str);
        let listen = match get(LISTEN) {
            Some(text) => text
                .parse()
                .map_err(|_| format!("{LISTEN}: not an IP address and a port, as 127.0.0.1:3000"))?,
            None => SocketAddr::from((Ipv4Addr::LOCALHOST, 3000)),
        };
        let public_url = match get(PUBLIC_URL) {
            Some(text) => public_url(text).map_err(|error| format!("{PUBLIC_URL}: {error}"))?,
            None if listen.ip().is_loopback() => {
                Url::parse(&format!("http://localhost:{}", listen.port())).expect("a URL")
            }
            None => {
                return Err(format!(
                    "{PUBLIC_URL}: needed when {LISTEN} is reached from other machines, as https://status.example.com"
                ));
            }
        };
        let mut proxies = proxies(get(PROXIES).unwrap_or_default()).map_err(|error| format!("{PROXIES}: {error}"))?;
        if public_url.scheme() == "https" && proxies.is_empty() {
            if !listen.ip().is_loopback() {
                return Err(format!(
                    "{PROXIES}: needed when {LISTEN} is reached from other machines: the address of the proxy that \
                     answers over HTTPS"
                ));
            }
            proxies = vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
        }
        Ok(Self {
            listen,
            data: get(DATA).unwrap_or("data").into(),
            public_url,
            proxies,
            policy: Policy::allowing(get(ALLOWED_NETWORKS).unwrap_or_default())
                .map_err(|error| format!("{ALLOWED_NETWORKS}: {error}"))?,
            file: None,
            plugins: get(PLUGINS).map(PathBuf::from),
            log: get(LOG).unwrap_or("info").to_owned(),
            unknown,
            secret: get(SECRET)
                .map(|text| secret(text).ok_or_else(|| format!("{SECRET}: not 64 hexadecimal digits")))
                .transpose()?,
        })
    }

    /// The public address without a slash at its end, to write a path after it: `https://status.example.com`.
    pub fn origin(&self) -> String {
        self.public_url.origin().ascii_serialization()
    }

    /// The secret that signs the cookies: the one given, else the one kept in `folder`.
    pub fn secret(&self, folder: &DataFolder) -> Result<[u8; 32], String> {
        match self.secret {
            Some(secret) => Ok(secret),
            None => folder.secret(),
        }
    }
}

/// Tells whether there is a secret, not which.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("listen", &self.listen)
            .field("data", &self.data)
            .field("public_url", &self.public_url.as_str())
            .field("proxies", &self.proxies)
            .field("policy", &self.policy)
            .field("file", &self.file)
            .field("plugins", &self.plugins)
            .field("log", &self.log)
            .field("unknown", &self.unknown)
            .field("secret", &self.secret.map(|_| "…"))
            .finish()
    }
}

fn read_file(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    File::open(path)?.take(FILE_LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::Error::other("longer than 64 KiB"));
    }
    Ok(text)
}

/// The settings of a file: a `NAME=value` on each line, but the empty ones and those that begin with `#`. A value may be
/// within quotes, which `systemd` takes away too.
fn lines(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut found = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |what: &str| format!("line {}: {what}", index + 1);
        let (name, value) = line.split_once('=').ok_or_else(|| at("not NAME=value"))?;
        let name = name.trim();
        if !NAMES.contains(&name) {
            return Err(at("not the name of a setting"));
        }
        let value = value.trim();
        let value = ['"', '\'']
            .iter()
            .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
            .unwrap_or(value)
            .trim();
        if value.is_empty() {
            continue;
        }
        if found.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(at(&format!("{name} is set twice")));
        }
    }
    Ok(found)
}

/// Reads the address the browsers ask for. Over plain HTTP they keep no session but with this machine itself.
fn public_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|_| "not a web address, as https://status.example.com")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("it begins with https://".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("only a name and maybe a port, as https://status.example.com".into());
    }
    let local = match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if url.scheme() == "http" && !local {
        return Err("it needs https://, since browsers keep nobody signed in over http:// but at localhost".into());
    }
    Ok(url)
}

/// Reads the addresses of the proxies, separated by commas or spaces. A network, as `172.30.0.0/28`, stands for each of
/// its addresses, since Bails compares addresses one by one; so it may be no larger than a `/24`, or a `/120` of IPv6.
fn proxies(text: &str) -> Result<Vec<IpAddr>, String> {
    let mut found = Vec::new();
    for (index, entry) in text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .enumerate()
    {
        let at = |what: &str| format!("entry {}: {what}", index + 1);
        let (address, prefix) = match entry.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (entry, None),
        };
        let address: IpAddr = address
            .parse()
            .map_err(|_| at("not an IP address, nor a network as 172.30.0.0/28"))?;
        let Some(prefix) = prefix else {
            found.push(address);
            continue;
        };
        let bits: u32 = if address.is_ipv4() { 32 } else { 128 };
        let free = prefix
            .parse::<u32>()
            .ok()
            .and_then(|prefix| bits.checked_sub(prefix))
            .ok_or_else(|| at("not a network, as 172.30.0.0/28"))?;
        if free > PROXY_NETWORK_BITS {
            return Err(at("too large a network: at most a /24, or a /120 of IPv6"));
        }
        for low in 0..1_u32 << free {
            found.push(match address {
                IpAddr::V4(ip) => Ipv4Addr::from_bits(ip.to_bits() >> free << free | low).into(),
                IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() >> free << free | u128::from(low)).into(),
            });
        }
    }
    Ok(found)
}

/// The bytes that 64 hexadecimal digits write.
fn secret(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let mut secret = [0; 32];
    for (index, byte) in secret.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(secret)
}

/// The folder of what the program keeps, which no other running program uses while this lives. What is made in it, only
/// the program's user reads.
#[derive(Debug)]
pub struct DataFolder {
    path: PathBuf,
    /// Locked until it is closed, also when the program is killed.
    _lock: File,
}

impl DataFolder {
    /// Opens the folder at `path`, which is made when there is none.
    pub fn open(path: &Path) -> Result<Self, String> {
        let failed = |error: io::Error| format!("the data folder {}: {error}", path.display());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(failed)?;
        let lock = private_file(&path.join("lock")).map_err(failed)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self {
                path: path.to_owned(),
                _lock: lock,
            }),
            Err(TryLockError::WouldBlock) => Err(format!(
                "the data folder {}: another Antilia Status is using it",
                path.display()
            )),
            Err(TryLockError::Error(error)) => Err(failed(error)),
        }
    }

    /// The database of the monitors, the one to back up.
    pub fn database(&self) -> Result<PathBuf, String> {
        self.file("antilia-status.db")
    }

    /// The database of the sessions and the open pages, which may be deleted while the program does not run.
    pub fn sessions(&self) -> Result<PathBuf, String> {
        self.file("sessions.db")
    }

    /// The path of `name`, an empty file when there was none. SQLite gives its other files the mode of this one.
    fn file(&self, name: &str) -> Result<PathBuf, String> {
        let path = self.path.join(name);
        private_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(path)
    }

    /// The secret kept in the folder, drawn the first time.
    fn secret(&self) -> Result<[u8; 32], String> {
        let path = self.path.join("secret");
        let failed = |error: io::Error| format!("{}: {error}", path.display());
        match File::open(&path) {
            Ok(file) => {
                let mut text = String::new();
                file.take(100).read_to_string(&mut text).map_err(failed)?;
                secret(text.trim()).ok_or_else(|| format!("{}: not 64 hexadecimal digits", path.display()))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut drawn = [0; 32];
                getrandom::fill(&mut drawn).map_err(|error| format!("no secret could be drawn: {error}"))?;
                self.keep(&path, &drawn).map_err(failed)?;
                Ok(drawn)
            }
            Err(error) => Err(failed(error)),
        }
    }

    /// Writes `secret` to `path`, whole or not at all.
    fn keep(&self, path: &Path, secret: &[u8; 32]) -> io::Result<()> {
        let new = self.path.join("secret.new");
        match fs::remove_file(&new) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = private_file(&new)?;
        for byte in secret {
            write!(file, "{byte:02x}")?;
        }
        writeln!(file)?;
        file.sync_all()?;
        fs::rename(&new, path)?;
        File::open(&self.path)?.sync_all()
    }
}

/// Opens the file at `path` as it is, or makes one that only its owner reads.
fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899AABBCCDDEEFF";

    fn read(given: &[(&str, &str)]) -> Result<Settings, String> {
        Settings::read(given.iter().map(|(name, value)| (name.into(), value.into())))
    }

    fn refused(given: &[(&str, &str)]) -> String {
        read(given).expect_err("refused")
    }

    #[test]
    fn nothing_given_serves_this_machine_alone() {
        let settings = read(&[("PATH", "/bin"), (LISTEN, " ")]).unwrap();
        assert_eq!(settings.listen.to_string(), "127.0.0.1:3000");
        assert_eq!(settings.data, Path::new("data"));
        assert_eq!(settings.origin(), "http://localhost:3000");
        assert!(settings.proxies.is_empty());
        assert_eq!(settings.log, "info");
        assert_eq!(settings.plugins, None);
        assert!(settings.unknown.is_empty());
    }

    #[test]
    fn the_environment_wins_over_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings");
        fs::write(
            &path,
            "# ours\n\nANTILIA_LISTEN=127.0.0.1:4000\n ANTILIA_DATA = \"/var/lib/a b\" \nANTILIA_LOG=\n",
        )
        .unwrap();
        let settings = read(&[(CONFIG, path.to_str().unwrap()), (LISTEN, "127.0.0.1:5000")]).unwrap();
        assert_eq!(settings.listen.port(), 5000);
        assert_eq!(settings.data, Path::new("/var/lib/a b"));
        assert_eq!(settings.log, "info");
    }

    #[test]
    fn a_wrong_line_is_told_by_its_number_alone() {
        for (text, error) in [
            ("\nhunter2", "line 2: not NAME=value"),
            ("ANTILIA_HUNTER2=1", "line 1: not the name of a setting"),
            ("ANTILIA_CONFIG=other", "line 1: not the name of a setting"),
            (
                "ANTILIA_LOG=info\nANTILIA_LOG=debug",
                "line 2: ANTILIA_LOG is set twice",
            ),
        ] {
            assert_eq!(lines(text).unwrap_err(), error);
        }
    }

    #[test]
    fn a_file_that_is_missing_or_too_long_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings");
        let given = [(CONFIG, path.to_str().unwrap())];
        assert!(refused(&given).starts_with("ANTILIA_CONFIG: "));
        fs::write(&path, "#".repeat(FILE_LIMIT as usize + 1)).unwrap();
        assert!(refused(&given).ends_with("longer than 64 KiB"));
    }

    #[test]
    fn a_public_address_is_https_or_this_machine() {
        for (given, origin) in [
            ("https://Status.Example.com/", "https://status.example.com"),
            ("https://status.example.com:8443", "https://status.example.com:8443"),
            ("http://localhost:3000", "http://localhost:3000"),
            ("http://127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("http://[::1]:3000", "http://[::1]:3000"),
        ] {
            assert_eq!(read(&[(PUBLIC_URL, given)]).unwrap().origin(), origin);
        }
        for given in [
            "status.example.com",
            "ftp://status.example.com",
            "http://status.example.com",
            "http://192.168.1.5:3000",
            "http://localhost.example.com",
            "https://user:hunter2@status.example.com",
            "https://status.example.com/status",
            "https://status.example.com/?hunter2",
        ] {
            let error = refused(&[(PUBLIC_URL, given)]);
            assert!(error.starts_with("ANTILIA_PUBLIC_URL: "), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn other_machines_need_a_public_address_and_a_proxy() {
        let everywhere = (LISTEN, "0.0.0.0:3000");
        let https = (PUBLIC_URL, "https://status.example.com");
        assert!(refused(&[everywhere]).starts_with("ANTILIA_PUBLIC_URL: "));
        assert!(refused(&[everywhere, https]).starts_with("ANTILIA_PROXIES: "));
        let settings = read(&[everywhere, https, (PROXIES, "172.30.0.2")]).unwrap();
        assert_eq!(settings.proxies, [IpAddr::from([172, 30, 0, 2])]);
        // A container whose port is published on this machine alone.
        assert!(read(&[everywhere, (PUBLIC_URL, "http://localhost:3000")]).is_ok());
        // The proxy on the same machine needs no word.
        assert_eq!(read(&[https]).unwrap().proxies.len(), 2);
    }

    #[test]
    fn a_small_network_of_proxies_is_each_of_its_addresses() {
        let found = proxies("10.0.0.6/30, ::1  fd00::/127").unwrap();
        let found: Vec<_> = found.iter().map(IpAddr::to_string).collect();
        assert_eq!(
            found,
            [
                "10.0.0.4", "10.0.0.5", "10.0.0.6", "10.0.0.7", "::1", "fd00::", "fd00::1"
            ]
        );
        assert_eq!(proxies("10.0.0.0/24").unwrap().len(), 256);
        for wrong in [
            "proxy",
            "10.0.0.0/23",
            "10.0.0.0/33",
            "10.0.0.0/",
            "fd00::/64",
            "0.0.0.0/0",
        ] {
            assert!(proxies(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_wrong_setting_is_named() {
        for name in [LISTEN, PROXIES, ALLOWED_NETWORKS, SECRET] {
            assert!(refused(&[(name, "wrong")]).starts_with(&format!("{name}: ")));
        }
        assert_eq!(read(&[("ANTILIA_PROXY", "::1")]).unwrap().unknown, ["ANTILIA_PROXY"]);
    }

    #[test]
    fn the_secret_is_never_shown() {
        let settings = read(&[(SECRET, HEX)]).unwrap();
        assert_eq!(settings.secret.unwrap()[..3], [0x00, 0x11, 0x22]);
        let shown = format!("{settings:?}");
        assert!(shown.contains("Some(\"…\")"), "{shown}");
        let error = refused(&[(SECRET, &HEX[1..])]);
        assert!(!error.contains(&HEX[2..10]), "{error}");
        assert!(secret(&"é".repeat(32)).is_none());
    }

    #[test]
    fn the_folder_keeps_the_secret_it_drew() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("new/data");
        let folder = DataFolder::open(&path).unwrap();
        let drawn = read(&[]).unwrap().secret(&folder).unwrap();
        assert_ne!(drawn, [0; 32]);
        assert_eq!(read(&[]).unwrap().secret(&folder).unwrap(), drawn);
        assert_ne!(read(&[(SECRET, HEX)]).unwrap().secret(&folder).unwrap(), drawn);

        folder.database().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o700);
        for name in ["secret", "antilia-status.db", "lock"] {
            assert_eq!(mode(&path.join(name)), 0o600, "{name}");
        }

        // One that was damaged is not replaced, which would sign everybody out without a word.
        fs::write(path.join("secret"), "short").unwrap();
        assert!(folder.secret().is_err());
        assert_eq!(fs::read_to_string(path.join("secret")).unwrap(), "short");
    }

    #[test]
    fn one_program_at_a_time_uses_a_folder() {
        let parent = tempfile::tempdir().unwrap();
        let first = DataFolder::open(parent.path()).unwrap();
        assert!(DataFolder::open(parent.path()).unwrap_err().contains("another"));
        drop(first);
        DataFolder::open(parent.path()).unwrap();
    }
}
