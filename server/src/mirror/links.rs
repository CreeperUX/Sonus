//! Who is sent to the bucket (`docs/r2-mirror.md`, section 5): a client that asks for it (`sonusMirror=1`), away
//! from home unless the owner says otherwise, with a short-lived presigned link. The links are as good as the object
//! for anyone who holds them, so they go to the signed-in user who asked and nowhere else: not to a log line, not to
//! an error.

use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ipnet::{IpNet, Ipv6Net};
use tracing::{debug, info};

/// Where clients are sent to the bucket from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Only from outside the home networks (the owner's choice, the default).
    Away,
    /// From anywhere.
    Always,
    /// Never: the mirror only uploads.
    Never,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Redirects {
    pub policy: Policy,
    /// The home's networks: a client in one of them is at home.
    pub home: Vec<IpNet>,
    /// The server's own name on the internet, when the home's addresses are to be told by it (`Home`).
    pub home_name: Option<String>,
    /// How long a link holds at least (seconds); it holds up to an hour more (links are signed on the hour).
    pub lifetime: u64,
}

/// The LAN's private ranges and this machine's own addresses (IPv4 and IPv6).
pub const DEFAULT_HOME_NETWORKS: &str = "10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 127.0.0.0/8, ::1/128, fc00::/7, fe80::/10";
pub const DEFAULT_LIFETIME: u64 = 3600;
/// S3's longest presigned link is 7 days; a link signed on the hour holds an hour more than asked.
const LONGEST: u64 = 6 * 24 * 3600;

impl Default for Redirects {
    fn default() -> Redirects {
        Redirects {
            policy: Policy::Away,
            home: parse_networks(DEFAULT_HOME_NETWORKS).expect("the default networks"),
            home_name: None,
            lifetime: DEFAULT_LIFETIME,
        }
    }
}

impl Redirects {
    /// `SONUS_R2_REDIRECT` (away, always, never), `SONUS_R2_HOME_NETWORKS` (CIDRs, commas between),
    /// `SONUS_R2_HOME_NAME` (the server's name, `music.example.com`), `SONUS_R2_LINK_LIFETIME` (1h, 30m, or seconds).
    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Result<Redirects, String> {
        let mut redirects = Redirects::default();
        if let Some(text) = get("SONUS_R2_REDIRECT") {
            redirects.policy = match text.to_ascii_lowercase().as_str() {
                "away" => Policy::Away,
                "always" => Policy::Always,
                "never" | "off" => Policy::Never,
                _ => return Err(format!("SONUS_R2_REDIRECT={text}: away (the default), always or never")),
            };
        }
        if let Some(text) = get("SONUS_R2_HOME_NETWORKS") {
            redirects.home = parse_networks(&text).map_err(|bad| format!("SONUS_R2_HOME_NETWORKS: {bad} is not a network like 192.168.1.0/24"))?;
        }
        if let Some(name) = get("SONUS_R2_HOME_NAME") {
            let fine = name.len() <= 253 && name.contains('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
            if !fine {
                return Err(format!("SONUS_R2_HOME_NAME={name} is not a name like music.example.com (no https://, no port)"));
            }
            redirects.home_name = Some(name);
        }
        if let Some(text) = get("SONUS_R2_LINK_LIFETIME") {
            redirects.lifetime = parse_lifetime(&text).ok_or_else(|| format!("SONUS_R2_LINK_LIFETIME={text} is not a time like 1h or 30m (1m to 6 days)"))?;
        }
        Ok(redirects)
    }

    /// Whether a client at this address may be sent to the bucket. `found`: what the home's name says now.
    pub fn applies(&self, client: IpAddr, found: &Home) -> bool {
        match self.policy {
            Policy::Always => true,
            Policy::Never => false,
            Policy::Away => {
                let client = client.to_canonical();
                !self.home.iter().any(|net| net.contains(&client)) && !found.contains(client)
            }
        }
    }

    /// When a link made now is signed, and how many seconds it holds from then: on the hour, so that one object has
    /// one link for the hour (a client's picture cache finds it again), holding at least `lifetime` from now.
    pub fn signing(&self, now: DateTime<Utc>) -> (DateTime<Utc>, u64) {
        let hour = now.timestamp() - now.timestamp().rem_euclid(3600);
        let signed = DateTime::from_timestamp(hour, 0).unwrap_or(now);
        (signed, self.lifetime + 3600)
    }
}

/// The home as the server's own name shows it (`SONUS_R2_HOME_NAME`). A device at home often reaches the server from a
/// public address: over IPv6 every device has one of its own, and a router may turn an IPv4 connection around under the
/// house's one. No list of private networks knows these, and a provider changes them; the name, kept up to date for the
/// clients anyway, always has the current ones.
#[derive(Debug, Default)]
pub struct Home(RwLock<Vec<IpNet>>);

/// How often the name is asked.
const LOOK_EVERY: Duration = Duration::from_secs(5 * 60);

impl Home {
    fn contains(&self, client: IpAddr) -> bool {
        self.0.read().is_ok_and(|nets| nets.iter().any(|net| net.contains(&client)))
    }

    /// Takes the name's addresses: an IPv6 one stands for its /64 (one home network), an IPv4 one for itself. An answer
    /// without any of one kind leaves the last ones of that kind: half an answer must not put half the home outside.
    /// Returns whether that changed anything.
    pub fn set(&self, addresses: impl IntoIterator<Item = IpAddr>) -> bool {
        let mut nets: Vec<IpNet> = addresses
            .into_iter()
            .map(|address| match address.to_canonical() {
                IpAddr::V6(v6) => IpNet::V6(Ipv6Net::new(v6, 64).expect("64 is a prefix").trunc()),
                v4 => IpNet::from(v4),
            })
            .collect();
        let Ok(mut now) = self.0.write() else { return false };
        let is_v4 = |net: &IpNet| matches!(net, IpNet::V4(_));
        let (four, six) = (nets.iter().any(is_v4), nets.iter().any(|net| !is_v4(net)));
        nets.extend(now.iter().filter(|net| if is_v4(net) { !four } else { !six }));
        nets.sort();
        nets.dedup();
        let changed = *now != nets;
        *now = nets;
        changed
    }

    /// Asks for the name's addresses now and every five minutes. An answer that does not come leaves the last one.
    pub async fn follow(self: Arc<Self>, name: String) {
        loop {
            match tokio::net::lookup_host((name.as_str(), 443)).await {
                // (the addresses are the owner's own: they are not logged)
                Ok(found) => {
                    let found: Vec<IpAddr> = found.map(|address| address.ip()).collect();
                    let addresses = found.len();
                    if self.set(found) {
                        info!(addresses, "R2 mirror: the home's addresses, by its name");
                    }
                }
                Err(e) => debug!("R2 mirror: the home's name has no answer now: {e}"),
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
}

/// Networks with commas between; a bare address is a network of one. Err: the first that is none.
fn parse_networks(text: &str) -> Result<Vec<IpNet>, String> {
    text.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.parse::<IpNet>().or_else(|_| entry.parse::<IpAddr>().map(IpNet::from)).map_err(|_| entry.to_string()))
        .collect()
}

fn parse_lifetime(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let (digits, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text.as_str(), "s"),
    };
    let seconds = digits.parse::<u64>().ok()?.checked_mul(match unit.trim() {
        "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 24 * 3600,
        _ => return None,
    })?;
    (60..=LONGEST).contains(&seconds).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn redirects(vars: &[(&str, &str)]) -> Result<Redirects, String> {
        let map: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Redirects::from_env(&|name| map.get(name).cloned())
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn away_from_home_only_by_default() {
        let r = redirects(&[]).unwrap();
        for home in ["192.168.1.20", "10.1.2.3", "172.20.0.5", "127.0.0.1", "::1", "fe80::1", "::ffff:192.168.1.20"] {
            assert!(!r.applies(ip(home), &Home::default()), "{home}");
        }
        for away in ["203.0.113.7", "172.32.0.1", "2001:db8::1", "::ffff:198.51.100.4"] {
            assert!(r.applies(ip(away), &Home::default()), "{away}");
        }
        assert_eq!(r.lifetime, 3600);
    }

    #[test]
    fn the_owner_decides() {
        let r = redirects(&[("SONUS_R2_HOME_NETWORKS", "192.168.50.0/24, 2001:db8:1::/48, 100.64.0.7")]).unwrap();
        assert!(
            !r.applies(ip("192.168.50.9"), &Home::default())
                && !r.applies(ip("100.64.0.7"), &Home::default())
                && !r.applies(ip("2001:db8:1::5"), &Home::default())
        );
        assert!(r.applies(ip("192.168.1.20"), &Home::default()) && r.applies(ip("127.0.0.1"), &Home::default()), "only the networks named");
        assert!(redirects(&[("SONUS_R2_REDIRECT", "always")]).unwrap().applies(ip("192.168.1.20"), &Home::default()));
        assert!(!redirects(&[("SONUS_R2_REDIRECT", "never")]).unwrap().applies(ip("203.0.113.7"), &Home::default()));
        assert!(redirects(&[("SONUS_R2_REDIRECT", "sometimes")]).is_err());
        assert!(redirects(&[("SONUS_R2_HOME_NETWORKS", "my lan")]).is_err());
    }

    #[test]
    fn the_homes_own_name_tells_its_public_addresses() {
        let r = redirects(&[("SONUS_R2_HOME_NAME", "music.example.com")]).unwrap();
        assert_eq!(r.home_name.as_deref(), Some("music.example.com"));
        let home = Home::default();
        assert!(r.applies(ip("2001:db8:1:2::9"), &home), "nothing known yet");
        assert!(home.set([ip("2001:db8:1:2::1"), ip("203.0.113.7"), ip("::ffff:203.0.113.7")]));
        assert!(!home.set([ip("203.0.113.7"), ip("2001:db8:1:2:ffff::")]), "the same networks");
        for at_home in ["2001:db8:1:2::9", "2001:db8:1:2:aaaa:bbbb:cccc:dddd", "203.0.113.7", "::ffff:203.0.113.7", "192.168.1.20"] {
            assert!(!r.applies(ip(at_home), &home), "{at_home}");
        }
        for away in ["2001:db8:1:3::9", "203.0.113.8", "2001:db8::1"] {
            assert!(r.applies(ip(away), &home), "{away}");
        }
        // the provider gives other addresses
        assert!(home.set([ip("2001:db8:7:7::1")]));
        assert!(r.applies(ip("2001:db8:1:2::9"), &home) && !r.applies(ip("2001:db8:7:7::9"), &home));
        assert!(!r.applies(ip("203.0.113.7"), &home), "an answer without an IPv4 address says nothing of the last one");
        assert!(home.set([ip("198.51.100.9")]));
        assert!(r.applies(ip("203.0.113.7"), &home) && !r.applies(ip("198.51.100.9"), &home) && !r.applies(ip("2001:db8:7:7::9"), &home));
        assert!(!home.set([]));
        // the owner's word goes before the name
        let always = redirects(&[("SONUS_R2_REDIRECT", "always")]).unwrap();
        assert!(always.applies(ip("2001:db8:7:7::9"), &home));
        for bad in ["https://music.example.com", "music.example.com:443", "music", "a b.c"] {
            assert!(redirects(&[("SONUS_R2_HOME_NAME", bad)]).is_err(), "{bad}");
        }
    }

    #[test]
    fn lifetimes() {
        assert_eq!(parse_lifetime("1h"), Some(3600));
        assert_eq!(parse_lifetime("30m"), Some(1800));
        assert_eq!(parse_lifetime("900"), Some(900));
        assert_eq!(parse_lifetime("2d"), Some(172_800));
        for bad in ["10s", "7d", "1y", "", "h"] {
            assert_eq!(parse_lifetime(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_are_signed_on_the_hour_and_hold_at_least_their_lifetime() {
        let r = Redirects::default();
        let now = DateTime::parse_from_rfc3339("2026-11-26T10:59:30Z").unwrap().with_timezone(&Utc);
        let (signed, expires) = r.signing(now);
        assert_eq!(signed.to_rfc3339(), "2026-11-26T10:00:00+00:00");
        assert!(signed.timestamp() + expires as i64 - now.timestamp() >= 3600);
        assert_eq!(r.signing(now - chrono::Duration::minutes(30)).0, signed, "one link for the hour");
    }
}
