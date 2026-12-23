//! Subsonic's `getScanStatus` and `startScan` answered from scan control when the Rust scanner runs (step 7e,
//! `docs/scanner.md` §5.3), in every format: Navidrome's own must never be reached then, or its scanner would run
//! beside the Rust one. Ported from Navidrome (GPL-3.0), © the Navidrome authors: `server/subsonic/library_scanning.go`
//! and `responses.ScanStatus`.

use std::sync::Arc;

use crate::scan::{ScanController, ScanError, ScanKind, ScanRequest, ScanStatus, parse_targets};
use crate::subsonic::params::Params;
use crate::subsonic::respond::{self, Envelope, Format, Payload, json_string, xml_text};

/// The methods answered here once scan control is the Rust scanner's.
pub const METHODS: &[&str] = &["getScanStatus", "startScan"];

/// Navidrome's time for a scan that never happened (`time.Time{}`): `lastScan` is always in its answer.
const ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// A Subsonic error: its code and Navidrome's message.
pub type Failure = (i32, String);

/// `GetScanStatus`.
pub async fn get_status(scan: &Arc<dyn ScanController>) -> Result<ScanStatus, Failure> {
    scan.status().await.map_err(|_| (respond::GENERIC, "Internal Error".to_string()))
}

/// `StartScan` for a signed-in user: admins only (`adminOnly`), `fullScan` and the `target`s as Go reads them, each
/// target's library one the user may see; the status once the scan runs. A scan already running is no error: Go starts
/// its scan in the background and only logs that it could not, so the answer is the running scan's status.
/// `libraries`: how many libraries the database has (Go's `GetAll`, for its special case).
pub async fn start(
    scan: &Arc<dyn ScanController>,
    params: &Params,
    is_admin: bool,
    user_libraries: &[i64],
    libraries: i64,
    user_name: &str,
) -> Result<ScanStatus, Failure> {
    if !is_admin {
        return Err((respond::AUTHORIZATION_FAIL, "User is not authorized for the given operation".to_string()));
    }
    let full = go_bool_or(params.get("fullScan"));
    let values: Vec<String> = params.all("target").into_iter().map(|v| String::from_utf8_lossy(v).into_owned()).collect();
    let targets = if values.is_empty() {
        Vec::new()
    } else {
        let targets = parse_targets(values.iter().map(String::as_str)).map_err(|e| (respond::GENERIC, e.to_string()))?;
        if let Some(t) = targets.iter().find(|t| !user_libraries.contains(&t.library_id)) {
            return Err((DATA_NOT_FOUND, format!("Library with ID {} not found", t.library_id)));
        }
        // Go's special case: the root of the database's only library is the whole library (`ScanAll`, not selective)
        crate::scan::whole_library_when_root(targets, libraries)
    };
    let request = ScanRequest { kind: if full { ScanKind::Full } else { ScanKind::Quick }, targets, requested_by: Some(user_name.to_string()) };
    match scan.start(request).await {
        Ok(status) => Ok(status),
        Err(ScanError::AlreadyRunning) => get_status(scan).await,
        Err(ScanError::InvalidTarget(why)) => Err((respond::GENERIC, format!("Invalid target parameter: {why}"))),
        Err(ScanError::UnknownLibrary(id)) => Err((DATA_NOT_FOUND, format!("Library with ID {id} not found"))),
        Err(ScanError::Refused(why)) => Err((respond::GENERIC, why)),
        // the start-up hold, Navidrome not answering: no failure of the scanner's, as Go words any other
        Err(ScanError::Unavailable(why)) => {
            tracing::warn!("startScan: {why}");
            Err((respond::GENERIC, "Internal error".to_string()))
        }
        Err(e) => {
            tracing::error!("startScan: {e}");
            Err((respond::GENERIC, "Internal error".to_string()))
        }
    }
}

/// Subsonic's "data not found".
const DATA_NOT_FOUND: i32 = 70;

/// `req.Values.BoolOr(param, false)`: true when `"/true/on/1/"` contains `"/" + lowercase value + "/"` (so `on`,
/// `TRUE` and even `true/on` are true; `t`, `yes` and an empty value are not); false when the parameter is absent.
fn go_bool_or(value: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(value).to_lowercase();
    "/true/on/1/".contains(&format!("/{lower}/"))
}

/// The answer: `scanStatus` as Go's `responses.ScanStatus` writes it (`lastScan` always; `error`, `scanType` and
/// `elapsedTime` only when set), or the error.
pub fn render(envelope: &Envelope, format: &Format, result: &Result<ScanStatus, Failure>) -> (&'static str, Vec<u8>) {
    let status = match result {
        Ok(status) => status,
        Err((code, message)) => return respond::render(envelope, format, &Payload::Error { code: *code, message }),
    };
    let last_scan = status.last_scan.as_deref().unwrap_or(ZERO_TIME);
    let scan_type = status.go_scan_type();
    let error = status.error.as_deref().unwrap_or("");
    let elapsed = status.elapsed_nanos();

    let mut json =
        format!("\"scanStatus\":{{\"scanning\":{},\"count\":{},\"folderCount\":{},\"lastScan\":", status.scanning, status.count, status.folder_count);
    json_string(&mut json, last_scan);
    if !error.is_empty() {
        json.push_str(",\"error\":");
        json_string(&mut json, error);
    }
    if !scan_type.is_empty() {
        json.push_str(",\"scanType\":");
        json_string(&mut json, &scan_type);
    }
    if elapsed != 0 {
        json.push_str(&format!(",\"elapsedTime\":{elapsed}"));
    }
    json.push('}');

    let mut xml = format!("<scanStatus scanning=\"{}\" count=\"{}\" folderCount=\"{}\" lastScan=\"", status.scanning, status.count, status.folder_count);
    xml_text(&mut xml, last_scan);
    xml.push('"');
    if !error.is_empty() {
        xml.push_str(" error=\"");
        xml_text(&mut xml, error);
        xml.push('"');
    }
    if !scan_type.is_empty() {
        xml.push_str(" scanType=\"");
        xml_text(&mut xml, &scan_type);
        xml.push('"');
    }
    if elapsed != 0 {
        xml.push_str(&format!(" elapsedTime=\"{elapsed}\""));
    }
    xml.push_str("></scanStatus>");
    respond::render_member(envelope, format, &json, &xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> Envelope {
        Envelope { version: "1.16.1".into(), kind: "navidrome".into(), server_version: "0.64.2".into(), open_subsonic: true }
    }

    #[test]
    fn the_status_is_written_as_go_writes_it() {
        let status = ScanStatus {
            scanning: true,
            count: 456,
            folder_count: 123,
            last_scan: Some("2006-01-02T15:04:00Z".into()),
            scan_type: Some(ScanKind::Full),
            selective: true,
            elapsed_ms: 2500,
            exact_elapsed_nanos: None,
            ..ScanStatus::default()
        };
        let (kind, body) = render(&envelope(), &Format::Json, &Ok(status.clone()));
        assert_eq!(kind, "application/json");
        assert_eq!(
            String::from_utf8(body).unwrap(),
            r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.64.2","openSubsonic":true,"scanStatus":{"scanning":true,"count":456,"folderCount":123,"lastScan":"2006-01-02T15:04:00Z","scanType":"full-selective","elapsedTime":2500000000}}}"#
        );
        let (kind, body) = render(&envelope(), &Format::Xml, &Ok(status));
        assert_eq!(kind, "application/xml");
        assert_eq!(
            String::from_utf8(body).unwrap(),
            r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="ok" version="1.16.1" type="navidrome" serverVersion="0.64.2" openSubsonic="true"><scanStatus scanning="true" count="456" folderCount="123" lastScan="2006-01-02T15:04:00Z" scanType="full-selective" elapsedTime="2500000000"></scanStatus></subsonic-response>"#
        );
        // never scanned: Go's zero time, and nothing optional
        let (_, body) = render(&envelope(), &Format::Jsonp(b"cb".to_vec()), &Ok(ScanStatus::default()));
        assert!(
            String::from_utf8(body).unwrap().ends_with(r#""scanStatus":{"scanning":false,"count":0,"folderCount":0,"lastScan":"0001-01-01T00:00:00Z"}}})"#)
        );
        let (_, body) = render(&envelope(), &Format::Json, &Err((50, "User is not authorized for the given operation".into())));
        assert!(String::from_utf8(body).unwrap().contains(r#""error":{"code":50,"message":"User is not authorized for the given operation"}"#));
    }

    #[test]
    fn full_scan_is_read_as_go_s_bool_or() {
        for yes in [&b"true"[..], b"TRUE", b"True", b"on", b"ON", b"1", b"true/on", b"on/1"] {
            assert!(go_bool_or(yes), "{}", String::from_utf8_lossy(yes));
        }
        for no in [&b""[..], b"t", b"T", b"yes", b"0", b"false", b"/", b"true/", b"x"] {
            assert!(!go_bool_or(no), "{}", String::from_utf8_lossy(no));
        }
    }
}
