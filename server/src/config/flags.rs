//! Navidrome's command line, as its root command reads it (cobra/pflag: `--name value`, `--name=value`, `-c value`,
//! `-cvalue`, `-nc value`). The container's arguments go to Navidrome unchanged; the gateway only looks for what
//! concerns it: the config file, `BaseURL` and `DataFolder`, which it reads too, and the address, port and TLS flags,
//! which would outrank the gateway's own settings for Navidrome and so stop it. Without Navidrome (`SONUS_NAVIDROME=off`)
//! nobody else reads them: every flag counts, and one that nobody knows stops the server, as it stopped Navidrome.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

#[derive(Debug, Default, PartialEq)]
pub struct Flags {
    /// `--configfile` / `-c`.
    pub config_file: Option<OsString>,
    /// The other flags that are settings, by the setting's lowercase dotted name (which is the flag's).
    pub settings: BTreeMap<&'static str, String>,
}

/// The root command's flags that take a value: long name, shorthand, and whether the gateway cannot run with it
/// (flags outrank the environment the gateway sets for Navidrome).
const VALUE_FLAGS: &[(&str, Option<char>, Refused)] = &[
    ("configfile", Some('c'), Refused::No),
    ("musicfolder", None, Refused::No),
    ("datafolder", None, Refused::No),
    ("cachefolder", None, Refused::No),
    ("loglevel", Some('l'), Refused::No),
    ("logfile", None, Refused::No),
    ("address", Some('a'), Refused::Listen),
    ("port", Some('p'), Refused::Listen),
    ("baseurl", None, Refused::No),
    ("tlscert", None, Refused::Tls),
    ("tlskey", None, Refused::Tls),
    ("unixsocketperm", None, Refused::No),
    ("sessiontimeout", None, Refused::No),
    ("scaninterval", None, Refused::No),
    ("uiloginbackgroundurl", None, Refused::No),
    ("transcodingcachesize", None, Refused::No),
    ("imagecachesize", None, Refused::No),
    ("albumplaycountmode", None, Refused::No),
    ("prometheus.metricspath", None, Refused::No),
];

/// Flags that Navidrome takes and does nothing with: not among the settings it reads (`viper.BindPFlag`).
const UNREAD: [&str; 4] = ["nobanner", "scaninterval", "albumplaycountmode", "autoimportplaylists"];

/// The root command's flags that take no value (`--nobanner`, or `--nobanner=false`).
const BOOL_FLAGS: &[(&str, Option<char>)] = &[
    ("nobanner", Some('n')),
    ("enabletranscodingconfig", None),
    ("enabletranscodingcancellation", None),
    ("autoimportplaylists", None),
    ("prometheus.enabled", None),
    ("help", Some('h')),
    ("version", Some('v')),
];

/// Questions to Navidrome, no settings: without it nobody answers them.
const ASKS: [&str; 2] = ["help", "version"];

#[derive(Clone, Copy, PartialEq)]
enum Refused {
    No,
    Listen,
    Tls,
}

/// A subcommand's own options written `--name=value` as `--name value`.
pub fn spread(args: Vec<OsString>, names: &[&str]) -> Vec<OsString> {
    let apart = |arg: &OsString| {
        let (name, value) = arg.to_str()?.strip_prefix("--")?.split_once('=')?;
        names.contains(&name).then(|| [format!("--{name}").into(), value.into()])
    };
    args.into_iter().flat_map(|arg| apart(&arg).map_or_else(|| vec![arg], Vec::from)).collect()
}

/// One of the server's own flags among a subcommand's arguments, with its value, taken from `rest` when it stands by itself:
/// what `Config::load` is to be given. None: the server has no such flag, so the subcommand was asked for something it does
/// not know.
pub fn own(arg: &OsStr, rest: &mut impl Iterator<Item = OsString>) -> Option<Vec<OsString>> {
    let text = arg.to_str()?;
    let name = text.strip_prefix("--").map(|long| long.split('=').next().unwrap_or_default());
    if BOOL_FLAGS.iter().any(|flag| Some(flag.0) == name) {
        return Some(vec![arg.to_owned()]);
    }
    let takes = |flag: &&(&str, Option<char>, Refused)| Some(flag.0) == name || flag.1.is_some_and(|short| text == format!("-{short}"));
    VALUE_FLAGS.iter().find(takes)?;
    let mut own = vec![arg.to_owned()];
    if !text.contains('=') {
        own.push(rest.next()?);
    }
    Some(own)
}

/// Reads the flags the gateway cares about. Errors for what would make Navidrome escape the gateway: its own address,
/// port or TLS on the command line, or a subcommand (`navidrome scan`), which does not run the server at all. `alone`:
/// there is no Navidrome, so its address and port are this server's, and what Navidrome would refuse is refused here.
pub fn scan(args: &[OsString], alone: bool) -> Result<Flags, String> {
    let mut flags = Flags::default();
    let mut found = |name: &'static str, refused: Refused, value: &OsStr| -> Result<(), String> {
        match refused {
            Refused::Listen if !alone => Err(format!(
                "--{name} is on the command line: the Sonus server listens in Navidrome's place and gives Navidrome its own \
                 address; set ND_ADDRESS / ND_PORT (or Address / Port in navidrome.toml) instead"
            )),
            Refused::Tls => Err(format!("--{name} is on the command line, but the Sonus server serves plain HTTP: put TLS in a proxy in front of it")),
            _ => {
                if name == "configfile" {
                    flags.config_file = Some(value.to_owned());
                } else if !UNREAD.contains(&name) {
                    flags.settings.insert(name, value.to_string_lossy().into_owned());
                }
                Ok(())
            }
        }
    };
    let unknown = |flag: &str| if alone { Err(format!("{flag} is on the command line: the Sonus server has no such flag")) } else { Ok(()) };
    let positional = |arg: &str| {
        if alone { format!("\"{arg}\" is on the command line: the Sonus server has no such command") } else { positional(arg) }
    };

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        let Some(text) = arg.to_str() else {
            return Err(format!("{}: an argument Navidrome's server does not take (a command?)", arg.to_string_lossy()));
        };
        if text == "--" {
            if let Some(next) = args.get(i) {
                return Err(positional(&next.to_string_lossy()));
            }
            break;
        }
        if let Some(long) = text.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            if let Some(&(name, _, refused)) = VALUE_FLAGS.iter().find(|f| f.0 == name) {
                let value = match inline {
                    Some(value) => OsString::from(value),
                    None => take_value(args, &mut i, name)?,
                };
                found(name, refused, &value)?;
            } else if let Some(&(name, _)) = BOOL_FLAGS.iter().find(|f| f.0 == name && !ASKS.contains(&f.0)) {
                found(name, Refused::No, OsStr::new(inline.unwrap_or("true")))?;
            } else {
                // Navidrome answers it, or does not know it and refuses it by itself
                unknown(&format!("--{name}"))?;
            }
            continue;
        }
        if let Some(cluster) = text.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (at, short) in cluster.char_indices() {
                if BOOL_FLAGS.iter().any(|f| f.1 == Some(short) && !(alone && ASKS.contains(&f.0))) {
                    continue;
                }
                let Some(&(name, _, refused)) = VALUE_FLAGS.iter().find(|f| f.1 == Some(short)) else {
                    unknown(&format!("-{short}"))?;
                    break; // Navidrome refuses it by itself
                };
                let rest = &cluster[at + short.len_utf8()..];
                let value = match rest.strip_prefix('=').unwrap_or(rest) {
                    "" if !rest.starts_with('=') => take_value(args, &mut i, name)?,
                    value => OsString::from(value),
                };
                found(name, refused, &value)?;
                break;
            }
            continue;
        }
        return Err(positional(text));
    }
    Ok(flags)
}

fn take_value(args: &[OsString], i: &mut usize, name: &str) -> Result<OsString, String> {
    let value = args.get(*i).cloned().ok_or_else(|| format!("--{name} needs a value"))?;
    *i += 1;
    Ok(value)
}

fn positional(arg: &str) -> String {
    format!(
        "\"{arg}\" is on the command line: the Sonus server runs Navidrome's server only; run Navidrome's commands with \
         /app/navidrome itself (docker exec)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subcommand_knows_its_options_from_the_servers() {
        let args = |text: &str| text.split_whitespace().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(spread(args("--kind=ar --all --other=1 al-1=2"), &["kind"]), args("--kind ar --all --other=1 al-1=2"));
        let known = |text: &str| {
            let mut args = args(text).into_iter();
            own(&args.next().unwrap(), &mut args).map(|own| (own.len(), args.count()))
        };
        assert_eq!(known("--datafolder /data x"), Some((2, 1)));
        assert_eq!(known("--configfile=/a.toml x"), Some((1, 1)));
        assert_eq!(known("-c /a.toml"), Some((2, 0)));
        assert_eq!(known("--nobanner x"), Some((1, 1)));
        for bad in ["--dryrun", "--dry-run=true", "-dry-run", "--datafolder", "x", "-"] {
            assert_eq!(known(bad), None, "{bad}");
        }
    }

    fn scan_str(args: &[&str]) -> Result<Flags, String> {
        scan(&args.iter().map(OsString::from).collect::<Vec<_>>(), false)
    }

    fn settings(args: &[&str]) -> Vec<(&'static str, String)> {
        scan_str(args).unwrap().settings.into_iter().collect()
    }

    #[test]
    fn the_config_file_and_base_url_are_read_in_every_spelling() {
        for args in [
            &["--configfile", "/data/a.toml"][..],
            &["--configfile=/data/a.toml"],
            &["-c", "/data/a.toml"],
            &["-c/data/a.toml"],
            &["-c=/data/a.toml"],
            &["-nc", "/data/a.toml"],
            &["--nobanner", "-c", "/x.toml", "--musicfolder", "/music", "-c", "/data/a.toml"],
        ] {
            assert_eq!(scan_str(args).unwrap().config_file, Some(OsString::from("/data/a.toml")), "{args:?}");
        }
        assert_eq!(settings(&["--baseurl", "/music"]), [("baseurl", "/music".into())]);
        assert_eq!(settings(&["--datafolder=/data", "--musicfolder", "/music"]), [("datafolder", "/data".into()), ("musicfolder", "/music".into())]);
        assert_eq!(settings(&["--loglevel", "--baseurl"]), [("loglevel", "--baseurl".into())], "a value that looks like a flag is a value");
        assert_eq!(
            settings(&["--prometheus.enabled", "--enabletranscodingconfig=false"]),
            [("enabletranscodingconfig", "false".into()), ("prometheus.enabled", "true".into())]
        );
        assert_eq!(scan_str(&[]).unwrap(), Flags::default());
        assert_eq!(scan_str(&["--unknown", "--nobanner", "--scaninterval=1h", "--help", "--"]).unwrap(), Flags::default());
    }

    #[test]
    fn what_would_bypass_the_gateway_is_refused() {
        for args in [
            &["--port", "4533"][..],
            &["--port=4533"],
            &["-p", "4533"],
            &["-np4533"],
            &["--address", "0.0.0.0"],
            &["-a0.0.0.0"],
            &["--tlscert", "/c.pem"],
            &["--tlskey=/k.pem"],
            &["scan"],
            &["--musicfolder", "/music", "user", "list"],
            &["--", "scan"],
        ] {
            assert!(scan_str(args).is_err(), "{args:?}");
        }
        assert!(scan_str(&["-l", "-p"]).is_ok(), "-p is -l's value here");
        assert!(scan_str(&["--configfile"]).is_err(), "a value is missing");
    }
}
