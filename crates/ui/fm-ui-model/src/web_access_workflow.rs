//! Web access window state and presentation (RC-007, RC-014).
//!
//! The Web access window's poll timing, reach URL selection, pairing code
//! grouping, timestamp wording, and refusal/trust/problem/role catalog
//! messages live here so any shell can present the same pairing workflow.

use fm_protocol::{WebAccessRefusal, WebCertProblem, WebDeviceRole, WebGatewayStatus, WebTrust};

use crate::i18n::{Arg, Locale, Msg};

/// How often the open window asks for the gateway status, in seconds.
pub const POLL_SECONDS: f64 = 1.0;

/// The window's open state, the role the next pairing grants, and when it
/// last asked for the status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebAccessWindow {
    pub open: bool,
    pub role: WebDeviceRole,
    /// The egui time of the latest status poll, in milliseconds.
    pub last_poll_ms: Option<u64>,
    /// The address the reach card shows as a QR code (the mDNS one, else
    /// the main one, when none was picked or the picked one is gone).
    pub reach: Option<String>,
    /// Whether the certificate install card is expanded.
    pub install_open: bool,
}

impl Default for WebAccessWindow {
    fn default() -> Self {
        Self {
            open: false,
            role: WebDeviceRole::Operator,
            last_poll_ms: None,
            reach: None,
            install_open: false,
        }
    }
}

impl WebAccessWindow {
    /// Whether a status poll is due at `now_seconds` (egui time); records it
    /// when it is.
    pub fn poll_due(&mut self, now_seconds: f64) -> bool {
        // Whole milliseconds keep the window state comparable.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let now_ms = (now_seconds.max(0.0) * 1_000.0) as u64;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let period_ms = (POLL_SECONDS * 1_000.0) as u64;
        let due = self
            .last_poll_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= period_ms);
        if due {
            self.last_poll_ms = Some(now_ms);
        }
        due
    }
}

/// The catalog message wording a refusal for the operator.
#[must_use]
pub const fn refusal_message(refusal: WebAccessRefusal) -> Msg {
    match refusal {
        WebAccessRefusal::PermissionDenied => Msg::WebAccessRefusedPermission,
        WebAccessRefusal::WebSession => Msg::WebAccessRefusedWebSession,
        WebAccessRefusal::Unavailable => Msg::WebAccessRefusedUnavailable,
        WebAccessRefusal::UnknownDevice => Msg::WebAccessRefusedUnknownDevice,
        WebAccessRefusal::TooManyDevices => Msg::WebAccessRefusedTooMany,
        WebAccessRefusal::StorageFailed => Msg::WebAccessRefusedStorage,
    }
}

/// The trust's label in the gateway card.
#[must_use]
pub const fn trust_message(trust: WebTrust) -> Msg {
    match trust {
        WebTrust::Plain => Msg::WebAccessTrustPlain,
        WebTrust::LocalCa => Msg::WebAccessTrustLocalCa,
        WebTrust::Operator => Msg::WebAccessTrustOperator,
    }
}

/// The catalog message explaining a certificate problem.
#[must_use]
pub const fn problem_message(problem: WebCertProblem) -> Msg {
    match problem {
        WebCertProblem::ReloadFailed => Msg::WebAccessProblemReloadFailed,
        WebCertProblem::HostMismatch => Msg::WebAccessProblemHostMismatch,
        WebCertProblem::Expiring => Msg::WebAccessProblemExpiring,
    }
}

/// Every address that reaches the pages: the advertised mDNS one first,
/// then the main one, then the others.
#[must_use]
pub fn reach_urls(gateway: &WebGatewayStatus) -> Vec<&str> {
    let mut urls: Vec<&str> = Vec::with_capacity(gateway.urls.len() + 1);
    urls.extend(gateway.mdns_url());
    urls.push(gateway.url.as_str());
    for url in &gateway.urls {
        if !urls.contains(&url.as_str()) {
            urls.push(url);
        }
    }
    urls
}

/// The address the reach card shows: the picked one while it is listed,
/// else the first of [`reach_urls`].
#[must_use]
pub fn chosen_url<'a>(picked: Option<&str>, gateway: &'a WebGatewayStatus) -> &'a str {
    let urls = reach_urls(gateway);
    picked
        .and_then(|picked| urls.iter().copied().find(|url| *url == picked))
        .unwrap_or(urls[0])
}

/// The role's label in the role picker and the device table.
#[must_use]
pub const fn role_message(role: WebDeviceRole) -> Msg {
    match role {
        WebDeviceRole::Viewer => Msg::WebAccessRoleViewer,
        WebDeviceRole::Audio => Msg::WebAccessRoleAudio,
        WebDeviceRole::Operator => Msg::WebAccessRoleOperator,
        WebDeviceRole::Graphics => Msg::WebAccessRoleGraphics,
    }
}

/// `042 137`: the code in two groups of three for reading aloud.
#[must_use]
pub fn grouped_code(code: &str) -> String {
    if code.len() == 6 && code.is_ascii() {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

/// `Oct 14, 2026, 09:41:07 UTC` for Unix milliseconds.
#[must_use]
pub fn when(l: Locale, unix_ms: u64) -> String {
    let seconds = unix_ms / 1_000;
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    l.format(
        Msg::WebAccessWhen,
        &[
            ("date", Arg::Str(&l.date(days))),
            ("time", Arg::Str(&l.time_of_day(seconds))),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    fn gateway() -> WebGatewayStatus {
        WebGatewayStatus {
            url: "https://192.168.1.20:8443".into(),
            tls: false,
            fingerprint: None,
            trust: WebTrust::Plain,
            ca_fingerprint: None,
            cert_not_after_ms: None,
            cert_problem: None,
            urls: vec![
                "https://freemix-studio.local:8443".into(),
                "https://10.0.0.9:8443".into(),
            ],
            mdns: Some("freemix-studio.local".into()),
            pairing: None,
            devices: Vec::new(),
        }
    }

    #[test]
    fn the_mdns_address_leads_and_a_picked_one_sticks_while_listed() {
        let gateway = gateway();
        assert_eq!(
            reach_urls(&gateway),
            [
                "https://freemix-studio.local:8443",
                "https://192.168.1.20:8443",
                "https://10.0.0.9:8443"
            ]
        );
        assert_eq!(
            chosen_url(None, &gateway),
            "https://freemix-studio.local:8443"
        );
        assert_eq!(
            chosen_url(Some("https://10.0.0.9:8443"), &gateway),
            "https://10.0.0.9:8443"
        );
        assert_eq!(
            chosen_url(Some("https://gone:1"), &gateway),
            "https://freemix-studio.local:8443"
        );
        let mut plain = gateway.clone();
        plain.mdns = None;
        plain.urls.clear();
        assert_eq!(reach_urls(&plain), ["https://192.168.1.20:8443"]);
    }

    #[test]
    fn trust_and_problems_are_worded() {
        assert_eq!(
            trust_message(WebTrust::LocalCa).en(),
            "FreeMix certificate authority"
        );
        assert_eq!(
            trust_message(WebTrust::Operator).en(),
            "Your own certificate"
        );
        assert_eq!(
            trust_message(WebTrust::Plain).en(),
            "None: plain HTTP on this computer only"
        );
        assert_eq!(
            problem_message(WebCertProblem::HostMismatch),
            Msg::WebAccessProblemHostMismatch
        );
        assert_eq!(
            problem_message(WebCertProblem::ReloadFailed),
            Msg::WebAccessProblemReloadFailed
        );
        assert_eq!(
            problem_message(WebCertProblem::Expiring),
            Msg::WebAccessProblemExpiring
        );
        for role in [
            WebDeviceRole::Viewer,
            WebDeviceRole::Audio,
            WebDeviceRole::Operator,
            WebDeviceRole::Graphics,
        ] {
            assert!(!role_message(role).en().is_empty());
        }
    }

    #[test]
    fn codes_and_timestamps_read_for_the_operator() {
        assert_eq!(grouped_code("042137"), "042 137");
        assert_eq!(grouped_code("12"), "12");
        assert_eq!(grouped_code("ABC123"), "ABC 123");
        assert_eq!(when(Locale::ENGLISH, 0), "Jan 1, 1970, 00:00:00 UTC");
        let spanish = Locale::new(Language::Spanish);
        assert!(when(spanish, 0).contains("1970"));
    }

    #[test]
    fn the_open_window_polls_about_once_a_second() {
        let mut window = WebAccessWindow::default();
        assert!(!window.open);
        assert_eq!(window.role, WebDeviceRole::Operator);
        assert!(window.poll_due(10.0));
        assert!(!window.poll_due(10.5));
        assert!(window.poll_due(11.0));
        assert!(!window.poll_due(11.2));
    }

    #[test]
    fn refusals_are_worded() {
        assert_eq!(
            refusal_message(WebAccessRefusal::PermissionDenied).en(),
            "Managing web devices needs the admin role (start Studio with --role admin)"
        );
        assert_eq!(
            refusal_message(WebAccessRefusal::Unavailable),
            Msg::WebAccessRefusedUnavailable
        );
        assert_eq!(
            refusal_message(WebAccessRefusal::WebSession),
            Msg::WebAccessRefusedWebSession
        );
        assert_eq!(
            refusal_message(WebAccessRefusal::UnknownDevice),
            Msg::WebAccessRefusedUnknownDevice
        );
        assert_eq!(
            refusal_message(WebAccessRefusal::TooManyDevices),
            Msg::WebAccessRefusedTooMany
        );
        assert_eq!(
            refusal_message(WebAccessRefusal::StorageFailed),
            Msg::WebAccessRefusedStorage
        );
    }
}
