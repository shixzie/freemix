//! Scheduled title data sources run by the daemon's session scheduler.
//!
//! The poll call stays at its existing point in the scheduler loop; this
//! module owns the persisted source table and applies each refreshed row
//! through the existing authority command path (GX-005).

use std::{
    cell::RefCell,
    path::Path,
    time::{Duration, Instant},
};

use fm_daemon_journal::DurableStore;
use fm_persistence::StoredProject;
use fm_protocol::ServerIdentity;

use crate::{AppResult, NativeDaemon, ProcessShutdown, SharedControl, now_millis};

/// Scheduled title data sources (GX-005), runtime state.
pub(super) struct TitleDataSources {
    sources: RefCell<TitleRowSources>,
}

impl TitleDataSources {
    /// Loads the persisted sources from the bundle, starting their pollers.
    pub(super) fn load(bundle_root: &Path) -> Self {
        Self {
            sources: RefCell::new(TitleRowSources::load(bundle_root)),
        }
    }

    /// Configures one source from a request and returns its status.
    pub(super) fn configure(
        &self,
        request: fm_protocol::TitleRowSourceRequest,
        bundle_root: &Path,
    ) -> fm_protocol::TitleRowSourceResponse {
        self.sources.borrow_mut().configure(request, bundle_root)
    }

    /// Polls every scheduled title data source and applies each refreshed row
    /// as one authority `set_title_row` command (GX-005).
    #[allow(clippy::too_many_lines)] // one source's fetch and apply path
    pub(super) fn poll(
        &self,
        control: &SharedControl,
        store: &dyn DurableStore,
        authority: &ServerIdentity,
        durable: &mut StoredProject,
        mut native: Option<&mut NativeDaemon>,
        process_shutdown: Option<&ProcessShutdown>,
    ) -> AppResult<()> {
        let now = Instant::now();
        let mut sources = self.sources.borrow_mut();
        for source in sources.sources.values_mut() {
            if now < source.next_poll {
                continue;
            }
            source.next_poll = now + source.interval;
            let event = if let Some(url) = &source.url {
                let bytes = match fm_title_render::http_fetch::fetch(url) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        source.error = Some(error);
                        continue;
                    }
                };
                if source.last_http.as_deref() == Some(bytes.as_slice()) {
                    continue;
                }
                if let Err(error) = std::fs::write(source.source.path(), &bytes) {
                    source.error = Some(error.to_string());
                    continue;
                }
                source.source.invalidate();
                match fm_data::PollingSource::poll(&mut source.source) {
                    Ok(event) => {
                        source.last_http = Some(bytes);
                        event
                    }
                    Err(error) => {
                        source.error = Some(error.to_string());
                        continue;
                    }
                }
            } else {
                match fm_data::PollingSource::poll(&mut source.source) {
                    Ok(event) => event,
                    Err(error) => {
                        source.error = Some(error.to_string());
                        continue;
                    }
                }
            };
            let Some(event) = event else { continue };
            let values = match title_row_values(&event.value) {
                Ok(values) if !values.is_empty() => values,
                Ok(_) => continue,
                Err(error) => {
                    source.error = Some(error);
                    continue;
                }
            };
            let control_guard = control.borrow();
            let Some(title) = control_guard.show().title(source.input) else {
                source.error = Some("source input is no longer a title".to_owned());
                continue;
            };
            let base_revision = title.fields.revision();
            let on_air = control_guard
                .show()
                .desired_switcher()
                .on_air_usage(source.input)
                .is_some();
            drop(control_guard);
            let sequence = source.applied_rows.saturating_add(1);
            let command = fm_protocol::CommandMessage {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                id: format!("title-row-source-{}-{sequence}", source.input.get().get()),
                idempotency_key: format!(
                    "title-row-source-{}-{}-{sequence}",
                    source.input.get().get(),
                    now_millis()?
                ),
                expected_revision: None,
                deadline_ms: None,
                payload: fm_protocol::CommandPayload::SetTitleRow {
                    input: fm_protocol::WireInputId::from_domain(source.input),
                    base_revision,
                    require: if on_air {
                        fm_protocol::TitleAirRequirement::OnAir
                    } else {
                        fm_protocol::TitleAirRequirement::OffAir
                    },
                    values,
                    keep_live: source.keep_live,
                },
            };
            let delivery = crate::command_window::execute_authority_command(
                control,
                store,
                durable,
                &crate::development_principal()?,
                authority,
                &command,
                now_millis()?,
                native.as_deref_mut(),
                process_shutdown,
            )?;
            if matches!(delivery.result, fm_protocol::CommandResult::Accepted { .. }) {
                source.applied_rows = sequence;
                source.error = None;
            } else if let fm_protocol::CommandResult::Rejected { message, .. } = &delivery.result {
                source.error = Some(message.clone());
            }
        }
        Ok(())
    }
}

/// The extension of an HTTP source URL's path, lowercased.
fn url_path_extension(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
}

/// The bounded data format for `extension`.
fn source_format(extension: Option<&str>) -> Option<fm_data::FileFormat> {
    Some(match extension? {
        "json" => fm_data::FileFormat::Json(fm_data::ParseLimits::default()),
        "csv" => fm_data::FileFormat::Csv(fm_data::CsvOptions::default()),
        "xlsx" => fm_data::FileFormat::Xlsx { sheet: None },
        "ods" => fm_data::FileFormat::Ods { sheet: None },
        "html" | "htm" => fm_data::FileFormat::HtmlTable(fm_data::ParseLimits::default()),
        "rss" | "atom" => fm_data::FileFormat::Feed(fm_data::ParseLimits::default()),
        _ => return None,
    })
}

/// One scheduled title data source (GX-005).
struct TitleRowSource {
    input: fm_types::InputId,
    path: String,
    interval: Duration,
    keep_live: bool,
    source: fm_data::FilePollingSource,
    /// The HTTP URL this source fetches, when it is not a bundle file.
    url: Option<String>,
    /// The last HTTP body, so an unchanged response emits nothing.
    last_http: Option<Vec<u8>>,
    next_poll: Instant,
    applied_rows: u64,
    error: Option<String>,
}

/// Every scheduled title data source, keyed by title input.
#[derive(Default)]
struct TitleRowSources {
    sources: std::collections::BTreeMap<fm_types::InputId, TitleRowSource>,
}

/// The bundle document holding every scheduled title data source.
const TITLE_ROW_SOURCES_FILE: &str = "title-data-sources.v1";
/// Version of [`TITLE_ROW_SOURCES_FILE`].
const TITLE_ROW_SOURCES_VERSION: &str = "1";
/// Most sources one project may store.
const MAX_TITLE_ROW_SOURCES: usize = 128;

impl TitleRowSources {
    /// Loads the persisted sources from the bundle, starting their pollers.
    /// A missing document is empty; a malformed one is reported and ignored
    /// rather than preventing the daemon from starting.
    #[allow(clippy::too_many_lines)] // one strict parse per document field
    fn load(bundle_root: &std::path::Path) -> Self {
        let path = bundle_root.join(TITLE_ROW_SOURCES_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(error) => {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=read_failed\terror={error}");
                return Self::default();
            }
        };
        let mut sources = Self::default();
        let mut lines = text.lines();
        if lines.next() != Some(&format!("version={TITLE_ROW_SOURCES_VERSION}")) {
            eprintln!("FREEMIXD_TITLE_SOURCES\tstate=bad_version");
            return sources;
        }
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if sources.sources.len() == MAX_TITLE_ROW_SOURCES {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=too_many");
                return sources;
            }
            let Some((input, rest)) = line.split_once('\t') else {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=malformed\tline={line}");
                return sources;
            };
            let rest: Vec<&str> = rest.splitn(3, '\t').collect();
            let [interval, keep_live, source_path] = rest.as_slice() else {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=malformed\tline={line}");
                return sources;
            };
            let Ok(input) = input.parse::<u128>() else {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=malformed\tline={line}");
                return sources;
            };
            let Some(input) = std::num::NonZeroU128::new(input).map(fm_types::InputId::new) else {
                continue;
            };
            let Ok(interval_ms) = interval.parse::<u32>() else {
                eprintln!("FREEMIXD_TITLE_SOURCES\tstate=malformed\tline={line}");
                return sources;
            };
            let is_url = source_path.starts_with("http://") || source_path.starts_with("https://");
            let (resolved, format, url) = if is_url {
                let extension = url_path_extension(source_path);
                let Some(format) = source_format(extension.as_deref()) else {
                    continue;
                };
                let cache = std::env::temp_dir().join(format!(
                    "freemix-title-source-{}-{}.{}",
                    std::process::id(),
                    input.get().get(),
                    extension.as_deref().unwrap_or("data")
                ));
                (cache, format, Some((*source_path).to_owned()))
            } else {
                let relative = std::path::Path::new(source_path);
                if relative.is_absolute()
                    || relative
                        .components()
                        .any(|component| !matches!(component, std::path::Component::Normal(_)))
                {
                    eprintln!("FREEMIXD_TITLE_SOURCES\tstate=bad_path\tpath={source_path}");
                    continue;
                }
                let extension = relative
                    .extension()
                    .and_then(std::ffi::OsStr::to_str)
                    .map(str::to_ascii_lowercase);
                let Some(format) = source_format(extension.as_deref()) else {
                    continue;
                };
                (bundle_root.join(relative), format, None)
            };
            let interval = Duration::from_millis(u64::from(interval_ms));
            let mut source = fm_data::FilePollingSource::new(
                format!("title-row-{input}"),
                resolved,
                format,
                interval,
            );
            if fm_data::DataSource::start(&mut source).is_err() {
                continue;
            }
            sources.sources.insert(
                input,
                TitleRowSource {
                    input,
                    path: (*source_path).to_owned(),
                    interval,
                    keep_live: *keep_live == "1",
                    source,
                    url,
                    last_http: None,
                    next_poll: Instant::now(),
                    applied_rows: 0,
                    error: None,
                },
            );
        }
        sources
    }

    /// Writes the current source specs into the bundle atomically enough for
    /// a daemon restart to resume them.
    fn save(&self, bundle_root: &std::path::Path) -> std::io::Result<()> {
        use std::fmt::Write as _;
        let mut text = format!("version={TITLE_ROW_SOURCES_VERSION}\n");
        for source in self.sources.values() {
            let interval_ms = u32::try_from(source.interval.as_millis()).unwrap_or(u32::MAX);
            let _ = writeln!(
                text,
                "{}\t{interval_ms}\t{}\t{}",
                source.input.get().get(),
                u8::from(source.keep_live),
                source.path
            );
        }
        let path = bundle_root.join(TITLE_ROW_SOURCES_FILE);
        let temporary = bundle_root.join(format!("{TITLE_ROW_SOURCES_FILE}.tmp"));
        std::fs::write(&temporary, text)?;
        std::fs::rename(temporary, path)
    }

    /// Configures one source from a request and returns its status.
    #[allow(clippy::too_many_lines)] // one arm per source operation
    fn configure(
        &mut self,
        request: fm_protocol::TitleRowSourceRequest,
        bundle_root: &std::path::Path,
    ) -> fm_protocol::TitleRowSourceResponse {
        let input = request.input.to_domain();
        let response = |active, path, interval_ms, keep_live, applied_rows, error| {
            fm_protocol::TitleRowSourceResponse {
                protocol: request.protocol,
                request_id: request.request_id.clone(),
                input: request.input,
                active,
                path,
                interval_ms,
                keep_live,
                applied_rows,
                error,
            }
        };
        match request.operation {
            fm_protocol::TitleRowSourceOperation::Start {
                path,
                interval_ms,
                keep_live,
            } => {
                let is_url = path.starts_with("http://") || path.starts_with("https://");
                let (resolved, format, url) = if is_url {
                    let extension = url_path_extension(&path);
                    let Some(format) = source_format(extension.as_deref()) else {
                        return response(
                            false,
                            Some(path),
                            Some(interval_ms),
                            keep_live,
                            0,
                            Some("URL source must end in .json, .csv, .xlsx, .ods, .html, .htm, .rss, or .atom".to_owned()),
                        );
                    };
                    let cache = std::env::temp_dir().join(format!(
                        "freemix-title-source-{}-{}.{}",
                        std::process::id(),
                        input.get().get(),
                        extension.as_deref().unwrap_or("data")
                    ));
                    (cache, format, Some(path.clone()))
                } else {
                    let relative = std::path::Path::new(&path);
                    if relative.is_absolute()
                        || relative
                            .components()
                            .any(|component| !matches!(component, std::path::Component::Normal(_)))
                    {
                        return response(
                            false,
                            Some(path),
                            Some(interval_ms),
                            keep_live,
                            0,
                            Some("source path must be relative to the project bundle".to_owned()),
                        );
                    }
                    let extension = relative
                        .extension()
                        .and_then(std::ffi::OsStr::to_str)
                        .map(str::to_ascii_lowercase);
                    let Some(format) = source_format(extension.as_deref()) else {
                        return response(
                            false,
                            Some(path),
                            Some(interval_ms),
                            keep_live,
                            0,
                            Some("source must be .json, .csv, .xlsx, .ods, .html, .htm, .rss, or .atom".to_owned()),
                        );
                    };
                    (bundle_root.join(relative), format, None)
                };
                let interval = Duration::from_millis(u64::from(interval_ms));
                let mut source = fm_data::FilePollingSource::new(
                    format!("title-row-{input}"),
                    resolved,
                    format,
                    interval,
                );
                if let Err(error) = fm_data::DataSource::start(&mut source) {
                    return response(
                        false,
                        Some(path),
                        Some(interval_ms),
                        keep_live,
                        0,
                        Some(error.to_string()),
                    );
                }
                self.sources.insert(
                    input,
                    TitleRowSource {
                        input,
                        path: path.clone(),
                        interval,
                        keep_live,
                        source,
                        url,
                        last_http: None,
                        next_poll: Instant::now(),
                        applied_rows: 0,
                        error: None,
                    },
                );
                if let Err(error) = self.save(bundle_root) {
                    self.sources.remove(&input);
                    return response(
                        false,
                        Some(path),
                        Some(interval_ms),
                        keep_live,
                        0,
                        Some(format!("source could not be persisted: {error}")),
                    );
                }
                response(true, Some(path), Some(interval_ms), keep_live, 0, None)
            }
            fm_protocol::TitleRowSourceOperation::Stop => {
                self.sources.remove(&input);
                if let Err(error) = self.save(bundle_root) {
                    return response(
                        false,
                        None,
                        None,
                        false,
                        0,
                        Some(format!("source could not be persisted: {error}")),
                    );
                }
                response(false, None, None, false, 0, None)
            }
            fm_protocol::TitleRowSourceOperation::Status => match self.sources.get(&input) {
                Some(source) => response(
                    true,
                    Some(source.path.clone()),
                    Some(u32::try_from(source.interval.as_millis()).unwrap_or(u32::MAX)),
                    source.keep_live,
                    source.applied_rows,
                    source.error.clone(),
                ),
                None => response(false, None, None, false, 0, None),
            },
        }
    }
}

/// A flat row of scalar strings from a polled data value.
fn title_row_values(value: &fm_data::DataValue) -> Result<Vec<fm_protocol::TitleRowValue>, String> {
    let row = match value {
        fm_data::DataValue::Object(row) => row,
        fm_data::DataValue::List(rows) => match rows.first() {
            Some(fm_data::DataValue::Object(row)) => row,
            _ => return Err("source does not contain an object row".to_owned()),
        },
        _ => return Err("source does not contain an object row".to_owned()),
    };
    row.iter()
        .map(|(field, value)| {
            value
                .scalar_text()
                .map(|text| fm_protocol::TitleRowValue {
                    field: field.clone(),
                    value: text,
                })
                .ok_or_else(|| format!("field {field:?} is not a scalar value"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_row_sources_persist_and_resume() {
        let root = std::env::temp_dir().join(format!(
            "freemix-title-sources-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let input = fm_types::InputId::new(core::num::NonZeroU128::new(7).unwrap());
        let mut sources = TitleRowSources::default();
        let response = sources.configure(
            fm_protocol::TitleRowSourceRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "source-7".into(),
                input: fm_protocol::WireInputId::from_domain(input),
                operation: fm_protocol::TitleRowSourceOperation::Start {
                    path: "data/scores.json".into(),
                    interval_ms: 1_500,
                    keep_live: true,
                },
            },
            &root,
        );
        assert!(response.active, "{response:?}");
        let document = std::fs::read_to_string(root.join("title-data-sources.v1")).unwrap();
        assert!(
            document.starts_with("version=1\n7\t1500\t1\tdata/scores.json"),
            "{document}"
        );

        let restored = TitleRowSources::load(&root);
        let source = restored.sources.get(&input).expect("the source resumes");
        assert_eq!(source.path, "data/scores.json");
        assert_eq!(source.interval, Duration::from_millis(1_500));
        assert!(source.keep_live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
