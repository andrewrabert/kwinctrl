//! KWin's D-Bus scripting interface.

use std::fmt;
use std::str::FromStr;

use zbus::{Connection, Message, block_on};

/// Why talking to KWin failed.
#[derive(Debug)]
pub enum Error {
    Dbus(zbus::Error),
    /// KWin's version is missing from or unparsable in its support information.
    UnknownVersion,
    /// KWin is older than any version whose script D-Bus layout kwinctrl knows.
    UnsupportedVersion,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Dbus(e) => e.fmt(f),
            Self::UnknownVersion => f.write_str("could not determine KWin version"),
            Self::UnsupportedVersion => f.write_str("unsupported KWin version"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Dbus(e) => Some(e),
            Self::UnknownVersion | Self::UnsupportedVersion => None,
        }
    }
}

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Self {
        Self::Dbus(e)
    }
}

/// A KWin version, ordered by major, then minor, then patch.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Version(u32, u32, u32);

impl FromStr for Version {
    type Err = Error;

    /// Parses `major[.minor[.patch]]`; missing parts are 0.
    fn from_str(s: &str) -> Result<Self, Error> {
        let mut parts = s.split('.');
        let mut next = || -> Result<u32, Error> {
            parts
                .next()
                .map_or(Ok(0), |p| p.parse().map_err(|_| Error::UnknownVersion))
        };
        let version = Self(next()?, next()?, next()?);
        if parts.next().is_some() {
            return Err(Error::UnknownVersion);
        }
        Ok(version)
    }
}

/// D-Bus interface of a loaded script's `run` and `stop`.
type Interface = &'static str;

/// D-Bus object path of a loaded script, minus its id.
type PathPrefix = &'static str;

/// How KWin exposes a loaded script on D-Bus, from `version` onwards.
pub struct ApiVersion {
    /// First KWin version with this layout.
    version: Version,
    interface: Interface,
    path_prefix: PathPrefix,
}

/// Script D-Bus layouts by the first KWin version that uses each, newest first.
const NEWEST_FIRST: [ApiVersion; 3] = [
    ApiVersion {
        version: Version(5, 27, 80),
        interface: "org.kde.kwin.Script",
        path_prefix: "/Scripting/Script",
    },
    ApiVersion {
        version: Version(5, 21, 90),
        interface: "org.kde.kwin.Script",
        path_prefix: "/",
    },
    ApiVersion {
        version: Version(4, 96, 0),
        interface: "org.kde.kwin.Scripting",
        path_prefix: "/",
    },
];

/// The layout of the newest KWin in `NEWEST_FIRST`.
pub fn latest_api_version() -> ApiVersion {
    let [newest, ..] = NEWEST_FIRST;
    newest
}

/// Asks KWin for its version and returns that version's layout.
pub fn detect_api_version(conn: &Connection) -> Result<ApiVersion, Error> {
    let support_info = block_on(conn.call_method(
        Some("org.kde.KWin"),
        "/KWin",
        Some("org.kde.KWin"),
        "supportInformation",
        &(),
    ))?
    .body()
    .deserialize::<String>()?;
    let version = support_info
        .lines()
        .filter(|line| line.contains("KWin version:"))
        .find_map(|line| line.split_whitespace().nth(2))
        .ok_or(Error::UnknownVersion)?
        .parse::<Version>()?;
    NEWEST_FIRST
        .into_iter()
        .find(|api_version| version >= api_version.version)
        .ok_or(Error::UnsupportedVersion)
}

/// KWin's D-Bus scripting interface.
pub struct Kwin {
    conn: Connection,
    api_version: ApiVersion,
}

impl Kwin {
    /// Uses `conn` and `api_version`'s script layout.
    pub fn new(conn: Connection, api_version: ApiVersion) -> Self {
        Self { conn, api_version }
    }

    /// KWin's `getWindowInfo` reply for window `uuid`.
    pub fn window_info(&self, uuid: &str) -> Result<Message, Error> {
        Ok(block_on(self.conn.call_method(
            Some("org.kde.KWin"),
            "/KWin",
            Some("org.kde.KWin"),
            "getWindowInfo",
            &uuid,
        ))?)
    }

    /// Loads the JavaScript file at `path` into KWin under `name` and
    /// returns the script's id.
    pub fn load_script(&self, path: &str, name: &str) -> Result<i32, Error> {
        Ok(block_on(self.conn.call_method(
            Some("org.kde.KWin"),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            "loadScript",
            &(path, name),
        ))?
        .body()
        .deserialize::<i32>()?)
    }

    /// Runs and then stops loaded script `id`. The script is stopped even
    /// when running it fails; the run's error is returned in preference to
    /// the stop's.
    pub fn run_and_stop(&self, id: i32) -> Result<(), Error> {
        let object = format!("{}{id}", self.api_version.path_prefix);
        let run = self.call_script(&object, "run");
        let stop = self.call_script(&object, "stop");
        run.and(stop)
    }

    /// Loads the JavaScript file at `path` as `ww{pid}`, then runs and stops
    /// it.
    ///
    /// A PID is unique among running kwinctrl processes, and each process
    /// loads at most one script, so the name cannot collide.
    pub fn run_script(&self, path: &str) -> Result<(), Error> {
        let id = self.load_script(path, &format!("ww{}", std::process::id()))?;
        self.run_and_stop(id)
    }

    fn call_script(&self, object: &str, method: &str) -> Result<(), Error> {
        block_on(self.conn.call_method(
            Some("org.kde.KWin"),
            object,
            Some(self.api_version.interface),
            method,
            &(),
        ))?;
        Ok(())
    }
}
