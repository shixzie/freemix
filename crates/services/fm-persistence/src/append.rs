//! Appending another project's inputs and scenes into a bundle.
//!
//! Every input and scene of the source project is appended under fresh ids
//! allocated above the target's highest id, in source order. Scene layers,
//! their key/fill key inputs, scene-input links, and scene audio sources are
//! remapped to the fresh ids, and per-input audio strips travel with their
//! inputs. Name clashes are resolved with ` (2)`, ` (3)`, ... suffixes and
//! reported. Referenced media is copied into the target bundle's assets,
//! reusing identical files and renaming keys that would clash with different
//! contents. A folder slideshow's pictures are copied into a folder that did
//! not exist in the target (`slides`, else `slides-2`, ...). Title templates,
//! their fonts, and title images keep their exact keys: a clash with
//! different contents, or a title asset missing from the source, refuses the
//! append before anything is copied.
//!
//! Appended inputs keep their grades (SW-019). A library grade an appended
//! input uses is appended to the target library under a fresh id (renamed
//! on a name clash), and every imported LUT those grades reference is
//! copied to the target bundle under a fresh LUT id, with the grades'
//! LUT URIs rewritten to match. Library grades and LUTs no appended input
//! uses stay behind, except a carried program grade's library grade and
//! LUT.
//!
//! Appended audio buses, project outputs, stream destinations, Stinger
//! slots, the main mix, and the program grade travel too. Every id is fresh
//! in the target and every cross-reference is remapped; name clashes are
//! suffixed and reported, and Stinger slots take the lowest free numbers.
//! The target's own main mix and program grade win when both projects have
//! one, and the source's value is counted as skipped. Recording flags and
//! runtime state stay behind.

use core::convert::Infallible;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    num::NonZeroU128,
};

use fm_grade::Grade;
use fm_model::{
    AnimationPresetId, AudioBus, BusSend, Cue, CueAction, CueList, CueRunState, GradeId,
    GradeSource, InputCategory, InputCategoryId, InputKind, InputLifecycle, LogicalAudioMap,
    LogicalMultiViewCell, LogicalOutputConfig, LogicalOutputSlot, LogicalOutputSource, LutId,
    MAX_ANIMATION_PRESET_NAME_BYTES, MAX_CRAWLS, MAX_CUE_LISTS, MAX_GRADE_NAME_BYTES,
    MAX_INPUT_CATEGORIES, MAX_INPUT_CATEGORY_NAME_BYTES, MAX_LOGICAL_OUTPUTS, MAX_LUT_NAME_BYTES,
    MAX_MIX_NUMBER, MAX_PLAYLIST_ENTRIES, MAX_PREVIEW_STATES, MAX_PROJECT_ANIMATION_PRESETS,
    MAX_SCOREBOARDS, MAX_SCRIPT_NAME_BYTES, MAX_SCRIPTS, MAX_SECONDARY_MIXES, MAX_SHORTCUTS,
    MAX_STREAM_TARGET_NAME_BYTES, MAX_STREAM_TARGETS, MixNumber, PlaylistEntry, PlaylistLoop,
    PlaylistTransition, Project, ProjectGrade, ProjectLut, Scene, Script, SecondaryMixConfig,
    SecondaryMixSource, Shortcut, ShortcutAction, SourceRef, StingerConfig, StingerSlotNumber,
    StreamTargetId, TRANSITION_FAVORITE_COUNT, TransitionEffect, TransitionFavorite,
    TransitionFavorites, UserAnimationPreset, lut_asset_uri, lut_id_from_uri,
};
use fm_types::alert_rules::AlertRuleSetting;
use fm_types::display::{DisplayOutputConfig, DisplayOutputSlot, DisplayOutputSource};
use fm_types::live_lan::{LiveLanConfig, LiveLanSource};
use fm_types::reel::{MAX_REELS, ReelClip, ReelSpec};
use fm_types::replay::ReplaySettings;
use fm_types::{
    BusId, InputId, MAX_INPUT_NAME_BYTES, MAX_PROJECT_CLOCK_NAME_LEN, MAX_PROJECT_CLOCKS, OutputId,
    ProjectClock, ProjectClockKind, SceneId,
};

use crate::{
    AssetAuditIssue, AssetDisposition, BundleControl, BundleError, BundlePhase, BundleProgress,
    NoBundleControl, ProjectStore, StoredProject,
    asset::asset_uri_key,
    bundle::report_progress,
    fsutil,
    media::{asset_uri, place_file, suffixed_key},
    title_template::template_issue,
};

const MAX_NAME_SUFFIX: u32 = 10_000;

fn appended_asset_bytes(assets: &[AppendedAsset]) -> u64 {
    assets
        .iter()
        .filter_map(|asset| match asset.disposition {
            AppendedAssetDisposition::Placed(AssetDisposition::Copied { bytes }) => Some(bytes),
            AppendedAssetDisposition::MissingInSource
            | AppendedAssetDisposition::Placed(AssetDisposition::Reused) => None,
        })
        .fold(0_u64, u64::saturating_add)
}

/// An appended entity whose name was changed to avoid a clash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenamedEntity<Id> {
    /// Id in the source project.
    pub source_id: Id,
    pub from: String,
    pub to: String,
}

/// How one referenced source asset was carried into the target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppendedAssetDisposition {
    /// Copied to, or reused at, `target_uri`.
    Placed(AssetDisposition),
    /// The source asset did not resolve; the URI was kept (or renamed when the
    /// target already used the key) and remains unresolved in the target.
    MissingInSource,
}

/// One distinct source media URI and where it went.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppendedAsset {
    pub source_uri: String,
    pub target_uri: String,
    pub disposition: AppendedAssetDisposition,
}

/// Source content that append does not carry over.
///
/// Outputs, audio buses, stream destinations, Stingers, secondary mixes, and
/// logical outputs are always carried or the whole append is refused. Main
/// mix and program grade stay with the target when it already has one.
/// Display outputs whose display selector conflicts with the target (or that
/// find no free slot) are counted here.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent singleton conflicts
pub struct SkippedContent {
    pub outputs: usize,
    pub audio_buses: usize,
    pub stream_targets: usize,
    pub stingers: usize,
    /// Whether the source's main mix was left behind because the target
    /// already has one.
    pub main_mix: bool,
    /// Whether the source's program grade was left behind because the
    /// target already has one.
    pub program_grade: bool,
    /// Source fullscreen display outputs not carried because their display
    /// selector conflicted with the target or no slot was free.
    pub display_outputs: usize,
    /// Source alert rule settings left behind because the target already
    /// configures the same rule.
    pub alert_rules: usize,
    /// Whether non-default source transition favourites were left behind
    /// because the target already has non-default favourites.
    pub transition_favorites: bool,
    /// Whether a non-default source `LiveLAN` configuration was left behind
    /// because the target already has one.
    pub live_lan: bool,
    /// Whether non-default source replay settings were left behind because
    /// the target already has non-default replay settings.
    pub replay_settings: bool,
    /// Whether a non-default source playlist loop mode was left behind
    /// because the target playlist already has entries.
    pub playlist_loop: bool,
    /// Source shortcuts left behind because their key or OSC name clashed
    /// with a target shortcut.
    pub shortcuts: usize,
    /// Source PTZ preset virtual inputs left behind because the target
    /// already defines their camera and preset id.
    pub ptz_presets: usize,
}

/// Everything an append changed or declined to change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppendReport {
    /// Source input id to new target id, in source order.
    pub inputs: Vec<(InputId, InputId)>,
    /// Source scene id to new target id, in source order.
    pub scenes: Vec<(SceneId, SceneId)>,
    /// Source audio bus id to new target id, in source order.
    pub audio_buses: Vec<(BusId, BusId)>,
    /// Source output id to new target id, in source order.
    pub outputs: Vec<(OutputId, OutputId)>,
    /// Source stream destination id to new target id, in source order.
    pub stream_targets: Vec<(StreamTargetId, StreamTargetId)>,
    /// Source Stinger slot to its new target slot, in source order.
    pub stingers: Vec<(StingerSlotNumber, StingerSlotNumber)>,
    /// Source secondary mix number to its new target number, in source order.
    pub secondary_mixes: Vec<(MixNumber, MixNumber)>,
    /// Source logical output slot to its new target slot, in source order.
    pub logical_outputs: Vec<(LogicalOutputSlot, LogicalOutputSlot)>,
    /// Source display output slot to its new target slot, in source slot
    /// order, for every display output the append carried.
    pub display_outputs: Vec<(DisplayOutputSlot, DisplayOutputSlot)>,
    /// Source input category id to its new target id, in source order.
    pub input_categories: Vec<(InputCategoryId, InputCategoryId)>,
    /// Source animation preset id to its new target id, in source order.
    pub animation_presets: Vec<(AnimationPresetId, AnimationPresetId)>,
    /// Source playlist entry id to its new target id, in source order.
    pub playlist_entries: Vec<(u64, u64)>,
    /// Source highlight reel id to its new target id, in source order.
    pub reels: Vec<(u64, u64)>,
    /// Source script id to its new target id, in source order.
    pub scripts: Vec<(u64, u64)>,
    /// Source production clock name to its target name, in source order.
    pub production_clocks: Vec<(String, String)>,
    /// Source cue list id to its new target id, in source order.
    pub cue_lists: Vec<(u64, u64)>,
    /// Source shortcut id to its new target id, in source order, for every
    /// shortcut the append carried.
    pub shortcuts: Vec<(u64, u64)>,
    pub renamed_inputs: Vec<RenamedEntity<InputId>>,
    pub renamed_scenes: Vec<RenamedEntity<SceneId>>,
    pub renamed_audio_buses: Vec<RenamedEntity<BusId>>,
    pub renamed_outputs: Vec<RenamedEntity<OutputId>>,
    pub renamed_stream_targets: Vec<RenamedEntity<StreamTargetId>>,
    pub renamed_input_categories: Vec<RenamedEntity<InputCategoryId>>,
    pub renamed_animation_presets: Vec<RenamedEntity<AnimationPresetId>>,
    pub renamed_scripts: Vec<RenamedEntity<u64>>,
    pub renamed_production_clocks: Vec<RenamedEntity<String>>,
    /// Distinct source media URIs, sorted.
    pub assets: Vec<AppendedAsset>,
    /// Source library grade id to new target id, in source library order,
    /// for every library grade an appended input uses.
    pub grades: Vec<(GradeId, GradeId)>,
    /// Source LUT id to new target id, in source import order, for every
    /// LUT an appended grade references.
    pub luts: Vec<(LutId, LutId)>,
    pub skipped: SkippedContent,
}

impl ProjectStore {
    /// Appends `source`'s inputs and scenes to `target`, a project stored in
    /// this bundle, and copies their media into this bundle's assets.
    ///
    /// The returned project is validated but not saved; target runtime state
    /// and position are unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`BundleError::UnappliedJournal`] when the source journal holds
    /// unapplied batches, [`BundleError::IdSpaceExhausted`],
    /// [`BundleError::NoAvailableKey`], and store, validation, or I/O errors.
    /// Media copied before a later failure stays in the assets directory.
    pub fn append_project(
        &self,
        target: &StoredProject,
        source: &ProjectStore,
    ) -> Result<(StoredProject, AppendReport), BundleError> {
        self.append_project_controlled(target, source, &mut NoBundleControl)
    }

    /// Appends `source` with cooperative progress and cancellation. Copied
    /// media is not rolled back when cancelled, matching a later append error.
    ///
    /// # Errors
    ///
    /// Returns [`BundleError::Cancelled`] when `control` cancels, and the same
    /// errors as [`Self::append_project`].
    #[allow(clippy::too_many_lines)] // one linear pass over the source project
    pub fn append_project_controlled(
        &self,
        target: &StoredProject,
        source: &ProjectStore,
        control: &mut dyn BundleControl,
    ) -> Result<(StoredProject, AppendReport), BundleError> {
        let journal = source.scan_journal()?;
        if !journal.batches().is_empty() {
            return Err(BundleError::UnappliedJournal {
                batches: journal.batches().len(),
            });
        }
        let incoming = source.load()?;
        let incoming = incoming.project();
        let mut project = target.project().clone();

        let mut next_input = next_id(project.inputs().iter().map(|input| input.id.get()));
        let mut next_scene = next_id(project.scenes().iter().map(|scene| scene.id.get()));
        let mut next_bus = next_id(project.audio_buses().iter().map(|bus| bus.id.get()));
        let mut next_output = next_id(project.outputs().iter().map(|output| output.id.get()));
        let mut next_stream = next_id(
            project
                .stream_targets()
                .iter()
                .map(|target| target.id().get()),
        );
        let mut input_map = BTreeMap::new();
        let mut scene_map = BTreeMap::new();
        let mut bus_map = BTreeMap::new();
        let mut output_map = BTreeMap::new();
        let mut report = AppendReport {
            inputs: Vec::new(),
            scenes: Vec::new(),
            audio_buses: Vec::new(),
            outputs: Vec::new(),
            stream_targets: Vec::new(),
            stingers: Vec::new(),
            secondary_mixes: Vec::new(),
            logical_outputs: Vec::new(),
            display_outputs: Vec::new(),
            input_categories: Vec::new(),
            animation_presets: Vec::new(),
            playlist_entries: Vec::new(),
            reels: Vec::new(),
            scripts: Vec::new(),
            production_clocks: Vec::new(),
            cue_lists: Vec::new(),
            shortcuts: Vec::new(),
            renamed_inputs: Vec::new(),
            renamed_scenes: Vec::new(),
            renamed_audio_buses: Vec::new(),
            renamed_outputs: Vec::new(),
            renamed_stream_targets: Vec::new(),
            renamed_input_categories: Vec::new(),
            renamed_animation_presets: Vec::new(),
            renamed_scripts: Vec::new(),
            renamed_production_clocks: Vec::new(),
            assets: Vec::new(),
            grades: Vec::new(),
            luts: Vec::new(),
            skipped: SkippedContent::default(),
        };
        for input in incoming.inputs() {
            let id = InputId::new(allocate(&mut next_input)?);
            input_map.insert(input.id, id);
            report.inputs.push((input.id, id));
        }
        for scene in incoming.scenes() {
            let id = SceneId::new(allocate(&mut next_scene)?);
            scene_map.insert(scene.id, id);
            report.scenes.push((scene.id, id));
        }
        for bus in incoming.audio_buses() {
            let id = BusId::new(allocate(&mut next_bus)?);
            bus_map.insert(bus.id, id);
            report.audio_buses.push((bus.id, id));
        }
        for output in incoming.outputs() {
            let id = OutputId::new(allocate(&mut next_output)?);
            output_map.insert(output.id, id);
            report.outputs.push((output.id, id));
        }

        if control.is_cancelled() {
            return Err(BundleError::Cancelled);
        }
        let mut assets = self.append_assets(incoming, source, control)?;
        let uri_map = assets
            .iter()
            .map(|asset| (asset.source_uri.clone(), asset.target_uri.clone()))
            .collect::<BTreeMap<_, _>>();
        let folder_map = self.append_slideshow_folders(incoming, source, &mut assets, control)?;
        report.assets = assets;
        let bytes_copied = appended_asset_bytes(&report.assets);
        let assets_total = report.assets.len();
        report_progress(
            control,
            BundleProgress {
                phase: BundlePhase::Appending,
                assets_done: assets_total,
                assets_total,
                bytes_copied,
            },
        )?;

        append_scenes(&mut project, incoming, &input_map, &scene_map, &mut report)?;
        let category_map = append_input_categories(&mut project, incoming, &mut report)?;
        append_inputs(
            &mut project,
            incoming,
            &IdMaps {
                inputs: &input_map,
                scenes: &scene_map,
                uris: &uri_map,
                folders: &folder_map,
            },
            &mut report,
        )?;
        append_input_lifecycles(&mut project, incoming, &input_map, &category_map);
        append_title_documents(&mut project, incoming, &input_map)?;
        append_audio_buses(&mut project, incoming, &bus_map, &mut report)?;
        append_outputs(
            &mut project,
            incoming,
            &IdMaps {
                inputs: &input_map,
                scenes: &scene_map,
                uris: &uri_map,
                folders: &folder_map,
            },
            &output_map,
            &bus_map,
            &mut report,
        )?;
        append_stream_targets(
            &mut project,
            incoming,
            &output_map,
            &mut next_stream,
            &mut report,
        )?;
        let stinger_map = append_stingers(&mut project, incoming, &input_map, &mut report)?;
        let mix_map = append_secondary_mixes(&mut project, incoming, &input_map, &mut report)?;
        append_logical_outputs(
            &mut project,
            incoming,
            &IdMaps {
                inputs: &input_map,
                scenes: &scene_map,
                uris: &uri_map,
                folders: &folder_map,
            },
            &output_map,
            &bus_map,
            &mix_map,
            &mut report,
        )?;
        append_display_outputs(&mut project, incoming, &output_map, &mut report)?;
        append_animation_presets(&mut project, incoming, &mut report)?;
        append_transition_favorites(&mut project, incoming, &stinger_map, &mut report)?;
        append_alert_rules(&mut project, incoming, &mut report);
        append_live_lan(&mut project, incoming, &output_map, &mut report);
        append_playlist(
            &mut project,
            incoming,
            &input_map,
            &stinger_map,
            &mut report,
        )?;
        append_replay_settings(&mut project, incoming, &input_map, &mut report);
        append_reels(&mut project, incoming, &input_map, &mut report)?;
        append_scripts(&mut project, incoming, &mut report)?;
        let stream_map = report
            .stream_targets
            .iter()
            .copied()
            .collect::<BTreeMap<_, _>>();
        let script_map = report.scripts.iter().copied().collect::<BTreeMap<_, _>>();
        let clock_map = append_production_clocks(&mut project, incoming, &input_map, &mut report)?;
        let remap = CueRemap {
            inputs: &input_map,
            scripts: &script_map,
            streams: &stream_map,
            stingers: &stinger_map,
            clocks: &clock_map,
        };
        append_cue_lists(&mut project, incoming, &remap, &mut report)?;
        let cue_list_map = report.cue_lists.iter().copied().collect::<BTreeMap<_, _>>();
        append_shortcuts(&mut project, incoming, &remap, &cue_list_map, &mut report)?;
        append_ptz_presets(&mut project, incoming, &mut report)?;
        for (input, token) in incoming.screen_capture_restore_tokens() {
            if let Some(target) = input_map.get(input) {
                project.restore_screen_capture_restore_token(*target, token.clone());
            }
        }
        append_main_mix(&mut project, incoming, &input_map, &mut report);
        self.append_grading(
            &mut project,
            incoming,
            source,
            &IdMaps {
                inputs: &input_map,
                scenes: &scene_map,
                uris: &uri_map,
                folders: &folder_map,
            },
            &mut report,
        )?;

        if control.is_cancelled() {
            return Err(BundleError::Cancelled);
        }
        let appended = target.with_project(project)?;
        control.progress(BundleProgress {
            phase: BundlePhase::Complete,
            assets_done: assets_total,
            assets_total,
            bytes_copied,
        });
        Ok((appended, report))
    }

    #[allow(clippy::too_many_lines)] // one asset place/reuse/missing decision each
    fn append_assets(
        &self,
        incoming: &Project,
        source: &ProjectStore,
        control: &mut dyn BundleControl,
    ) -> Result<Vec<AppendedAsset>, BundleError> {
        if control.is_cancelled() {
            return Err(BundleError::Cancelled);
        }
        let mut assets = self.append_title_assets(incoming, source)?;
        let title_keys = assets
            .iter()
            .filter_map(|asset| asset_uri_key(&asset.target_uri).ok().map(str::to_owned))
            .collect::<BTreeSet<_>>();
        let title_uris = assets
            .iter()
            .map(|asset| asset.source_uri.clone())
            .collect::<BTreeSet<_>>();
        let uris = incoming
            .inputs()
            .iter()
            .flat_map(|input| input.kind.file_asset_uris())
            .map(str::to_owned)
            // Every file of a media list travels (IN-006).
            .chain(
                incoming
                    .media_lists()
                    .values()
                    .flat_map(|list| list.items.iter().map(|item| item.asset_uri.clone())),
            )
            // A media URI also used by a title was already placed verbatim.
            .filter(|uri| !title_uris.contains(uri))
            .collect::<BTreeSet<_>>();
        let assets_root = self.assets_root();
        // Keys handed to missing source assets exist only in the project, not
        // on disk, so they are tracked here: no later asset, present or
        // missing, may land on one, and a missing asset never takes a key a
        // later source asset would keep verbatim. Title keys are likewise
        // never handed to media.
        let source_keys = uris
            .iter()
            .filter_map(|uri| asset_uri_key(uri).ok().map(str::to_owned))
            .collect::<BTreeSet<_>>();
        let mut claimed_missing = BTreeSet::new();
        let assets_total = assets.len() + uris.len();
        let mut bytes_copied = appended_asset_bytes(&assets);
        report_progress(
            control,
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: assets.len(),
                assets_total,
                bytes_copied,
            },
        )?;
        for uri in &uris {
            if control.is_cancelled() {
                return Err(BundleError::Cancelled);
            }
            let uri = uri.clone();
            let appended = match asset_uri_key(&uri) {
                // A syntactically invalid URI can never resolve in any
                // bundle, so it is kept verbatim and reported as missing.
                Err(_) => AppendedAsset {
                    target_uri: uri.clone(),
                    source_uri: uri,
                    disposition: AppendedAssetDisposition::MissingInSource,
                },
                Ok(key) => {
                    let (target_uri, disposition) = if let Ok(resolved) =
                        source.resolve_asset_uri(&uri)
                    {
                        let (key, disposition) =
                            place_file(&assets_root, &resolved, key, |candidate| {
                                claimed_missing.contains(candidate)
                                    || title_keys.contains(candidate)
                            })?;
                        (
                            asset_uri(&key),
                            AppendedAssetDisposition::Placed(disposition),
                        )
                    } else {
                        // Keep the key only if nothing in the target occupies it,
                        // so a missing source asset never silently binds to an
                        // unrelated target file.
                        let key = (1..=MAX_NAME_SUFFIX)
                            .map(|attempt| suffixed_key(key, attempt))
                            .find(|candidate| {
                                (candidate == key || !source_keys.contains(candidate))
                                    && !claimed_missing.contains(candidate)
                                    && !title_keys.contains(candidate)
                                    && asset_uri_key(&asset_uri(candidate)).is_ok()
                                    && fs::symlink_metadata(assets_root.join(candidate)).is_err()
                            })
                            .ok_or_else(|| BundleError::NoAvailableKey {
                                key: key.to_owned(),
                            })?;
                        claimed_missing.insert(key.clone());
                        (asset_uri(&key), AppendedAssetDisposition::MissingInSource)
                    };
                    AppendedAsset {
                        source_uri: uri,
                        target_uri,
                        disposition,
                    }
                }
            };
            if let AppendedAssetDisposition::Placed(AssetDisposition::Copied { bytes }) =
                appended.disposition
            {
                bytes_copied = bytes_copied.saturating_add(bytes);
            }
            assets.push(appended);
            report_progress(
                control,
                BundleProgress {
                    phase: BundlePhase::Copying,
                    assets_done: assets.len(),
                    assets_total,
                    bytes_copied,
                },
            )?;
        }
        assets.sort_by(|left, right| left.source_uri.cmp(&right.source_uri));
        Ok(assets)
    }

    /// Copies each folder slideshow's pictures (IN-009) into a folder of
    /// this bundle that did not exist before (the source key, else
    /// `key-2`, `key-3`, ...), so the appended slideshow never shows the
    /// target's unrelated folder of the same name; returns the folder map
    /// and reports each copied picture in `assets`. A source folder that is
    /// missing still gets a fresh, empty folder.
    fn append_slideshow_folders(
        &self,
        incoming: &Project,
        source: &ProjectStore,
        assets: &mut Vec<AppendedAsset>,
        control: &mut dyn BundleControl,
    ) -> Result<BTreeMap<String, String>, BundleError> {
        let assets_root = self.assets_root();
        let mut folders = BTreeMap::new();
        for folder in crate::asset::folder_slideshow_uris(incoming) {
            if control.is_cancelled() {
                return Err(BundleError::Cancelled);
            }
            let Ok(base) = asset_uri_key(&folder).map(str::to_owned) else {
                continue;
            };
            let pictures = source.folder_picture_uris(&folder);
            let mut created = None;
            for attempt in 1..=MAX_NAME_SUFFIX {
                let key = suffixed_key(&base, attempt);
                let prefix = format!("{key}/");
                // Keys handed to missing source assets exist only in the
                // project, so they are checked as well as the disk.
                if asset_uri_key(&asset_uri(&key)).is_err()
                    || assets.iter().any(|asset| {
                        asset_uri_key(&asset.target_uri)
                            .is_ok_and(|taken| taken == key || taken.starts_with(&prefix))
                    })
                {
                    continue;
                }
                let directory = assets_root.join(&key);
                if let Some(parent) = directory.parent() {
                    fs::create_dir_all(parent)?;
                }
                match fs::create_dir(&directory) {
                    Ok(()) => {
                        created = Some((key, directory));
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let (key, directory) =
                created.ok_or_else(|| BundleError::NoAvailableKey { key: base.clone() })?;
            let copy = asset_uri(&key);
            for picture in pictures {
                if control.is_cancelled() {
                    return Err(BundleError::Cancelled);
                }
                let resolved = source
                    .resolve_asset_uri(&picture)
                    .map_err(|_| BundleError::UnresolvedAssets(source.audit_assets_of(incoming)))?;
                let name = picture.rsplit('/').next().unwrap_or_default();
                let bytes = fsutil::copy_new_file(&resolved, &directory.join(name))?;
                assets.push(AppendedAsset {
                    target_uri: format!("{copy}/{name}"),
                    source_uri: picture,
                    disposition: AppendedAssetDisposition::Placed(AssetDisposition::Copied {
                        bytes,
                    }),
                });
            }
            folders.insert(folder, copy);
        }
        assets.sort_by(|left, right| left.source_uri.cmp(&right.source_uri));
        Ok(folders)
    }

    /// Copies every title template, font, and image under its exact source
    /// key. Stored templates name their fonts by URI, so a key that would
    /// have to change is refused before anything is copied, as is a title
    /// asset missing from the source.
    fn append_title_assets(
        &self,
        incoming: &Project,
        source: &ProjectStore,
    ) -> Result<Vec<AppendedAsset>, BundleError> {
        let uris = source
            .title_asset_uris(incoming)
            .map_err(|(input, error)| {
                BundleError::UnresolvedAssets(vec![template_issue(input, &error)])
            })?;
        let missing = source.audit_title_assets(incoming);
        if !missing.is_empty() {
            return Err(BundleError::UnresolvedAssets(
                missing
                    .into_iter()
                    .map(|(input_id, reason)| AssetAuditIssue { input_id, reason })
                    .collect(),
            ));
        }
        let assets_root = self.assets_root();
        let mut planned = Vec::with_capacity(uris.len());
        for uri in uris {
            let resolved = source
                .resolve_asset_uri(&uri)
                .map_err(|_| BundleError::UnresolvedAssets(source.audit_assets_of(incoming)))?;
            let key = asset_uri_key(&uri)
                .map_err(|_| BundleError::TitleAssetRewriteUnsupported { uri: uri.clone() })?
                .to_owned();
            let occupant = assets_root.join(&key);
            if fs::symlink_metadata(&occupant).is_ok()
                && !(fs::metadata(&occupant).is_ok_and(|meta| meta.is_file())
                    && fsutil::same_contents(&resolved, &occupant)?)
            {
                return Err(BundleError::TitleAssetRewriteUnsupported { uri });
            }
            planned.push((uri, key, resolved));
        }
        let mut assets = Vec::with_capacity(planned.len());
        for (uri, key, resolved) in planned {
            let (placed, disposition) = place_file(&assets_root, &resolved, &key, |_| false)?;
            if placed != key {
                return Err(BundleError::TitleAssetRewriteUnsupported { uri });
            }
            assets.push(AppendedAsset {
                target_uri: uri.clone(),
                source_uri: uri,
                disposition: AppendedAssetDisposition::Placed(disposition),
            });
        }
        Ok(assets)
    }
}

impl ProjectStore {
    /// Copies each of `incoming`'s LUTs in `used` into this bundle under a
    /// fresh id, registering it in `grading`; returns the id map.
    fn append_luts(
        &self,
        grading: &mut fm_model::ProjectGrading,
        incoming: &Project,
        source: &ProjectStore,
        used: &BTreeSet<LutId>,
        report: &mut AppendReport,
    ) -> Result<BTreeMap<LutId, LutId>, BundleError> {
        let mut lut_map = BTreeMap::new();
        for lut in incoming
            .grading()
            .luts
            .iter()
            .filter(|lut| used.contains(&lut.id))
        {
            let id = self
                .fresh_lut_id(&grading.luts)
                .ok_or(BundleError::IdSpaceExhausted)?;
            let (text, _) =
                source
                    .load_lut_source(lut)
                    .map_err(|_| BundleError::UnresolvedLut {
                        uri: lut.asset_uri(),
                    })?;
            self.write_lut_source(id, &text)
                .map_err(|_| BundleError::UnresolvedLut {
                    uri: lut_asset_uri(id),
                })?;
            let name = unique_name(&lut.name, MAX_LUT_NAME_BYTES, |candidate| {
                grading.luts.iter().any(|other| other.name == candidate)
            })?;
            grading
                .add_lut(ProjectLut {
                    id,
                    name,
                    kind: lut.kind,
                    size: lut.size,
                })
                .map_err(grading_failure)?;
            lut_map.insert(lut.id, id);
            report.luts.push((lut.id, id));
        }
        Ok(lut_map)
    }

    /// Carries the appended inputs' and scene layers' grades, a carried
    /// program grade, the library grades they use, and the LUTs those grades
    /// reference into `project`, copying each LUT file into this bundle under
    /// its fresh id.
    #[allow(clippy::too_many_lines)] // grades, program grade, and LUTs in one plan
    fn append_grading(
        &self,
        project: &mut Project,
        incoming: &Project,
        source: &ProjectStore,
        maps: &IdMaps<'_>,
        report: &mut AppendReport,
    ) -> Result<(), BundleError> {
        let from = incoming.grading();
        let carry_program = from.program.is_some() && project.grading().program.is_none();
        report.skipped.program_grade = from.program.is_some() && !carry_program;
        if from.inputs.is_empty() && from.layers.is_empty() && !carry_program {
            return Ok(());
        }
        let used_grades = from
            .inputs
            .values()
            .chain(from.layers.values())
            .filter_map(|source| match source {
                GradeSource::Library(id) => Some(*id),
                GradeSource::Inline(_) => None,
            })
            .chain(from.program.as_ref().filter(|_| carry_program).and_then(
                |source| match source {
                    GradeSource::Library(id) => Some(*id),
                    GradeSource::Inline(_) => None,
                },
            ))
            .collect::<BTreeSet<_>>();
        let library = from
            .grades
            .iter()
            .filter(|grade| used_grades.contains(&grade.id))
            .collect::<Vec<_>>();
        let used_luts = library
            .iter()
            .map(|grade| &grade.grade)
            .chain(from.inputs.values().chain(from.layers.values()).filter_map(
                |source| match source {
                    GradeSource::Inline(grade) => Some(grade.as_ref()),
                    GradeSource::Library(_) => None,
                },
            ))
            .chain(
                from.program
                    .as_ref()
                    .filter(|_| carry_program)
                    .into_iter()
                    .filter_map(|source| match source {
                        GradeSource::Inline(grade) => Some(grade.as_ref()),
                        GradeSource::Library(_) => None,
                    }),
            )
            .filter_map(|grade| grade.lut.as_ref())
            .filter_map(|lut| lut_id_from_uri(&lut.asset_uri))
            .collect::<BTreeSet<_>>();

        let mut grading = project.grading().clone();
        let lut_map = self.append_luts(&mut grading, incoming, source, &used_luts, report)?;

        let mut grade_map = BTreeMap::new();
        for grade in library {
            let id = GradeId::new(
                fm_model::next_free_id(grading.grades.iter().map(|grade| grade.id.get()), |_| {
                    false
                })
                .ok_or(BundleError::IdSpaceExhausted)?,
            );
            let name = unique_name(&grade.name, MAX_GRADE_NAME_BYTES, |candidate| {
                grading.grades.iter().any(|other| other.name == candidate)
            })?;
            grading
                .insert_grade(
                    None,
                    ProjectGrade {
                        id,
                        name,
                        grade: relinked(&grade.grade, &lut_map),
                    },
                )
                .map_err(grading_failure)?;
            grade_map.insert(grade.id, id);
            report.grades.push((grade.id, id));
        }

        let mapped = |source: &GradeSource| match source {
            GradeSource::Library(id) => GradeSource::Library(grade_map[id]),
            GradeSource::Inline(grade) => GradeSource::Inline(Box::new(relinked(grade, &lut_map))),
        };
        for (input, source) in &from.inputs {
            let Some(&target) = maps.inputs.get(input) else {
                continue;
            };
            grading
                .set_input(target, Some(mapped(source)))
                .map_err(grading_failure)?;
        }
        // Appended scenes keep their layer ids.
        for (target, source) in &from.layers {
            let Some(&scene) = maps.scenes.get(&target.scene) else {
                continue;
            };
            grading
                .set_layer(
                    fm_model::SceneLayerRef::new(scene, target.layer),
                    Some(mapped(source)),
                )
                .map_err(grading_failure)?;
        }
        if carry_program {
            grading
                .set_program(from.program.as_ref().map(mapped))
                .map_err(grading_failure)?;
        }
        project.set_grading(grading);
        Ok(())
    }
}

/// `grade` with its LUT reference rewritten through `luts`.
fn relinked(grade: &Grade, luts: &BTreeMap<LutId, LutId>) -> Grade {
    let mut grade = grade.clone();
    if let Some(lut) = &mut grade.lut
        && let Some(target) = lut_id_from_uri(&lut.asset_uri).and_then(|id| luts.get(&id))
    {
        lut.asset_uri = lut_asset_uri(*target);
    }
    grade
}

/// Appended grades that do not fit the target (a full library or LUT table).
const fn grading_failure(error: fm_model::GradeEditError) -> BundleError {
    BundleError::Grading(error)
}

struct IdMaps<'a> {
    inputs: &'a BTreeMap<InputId, InputId>,
    scenes: &'a BTreeMap<SceneId, SceneId>,
    uris: &'a BTreeMap<String, String>,
    /// Source slideshow folder URI to its copy's URI.
    folders: &'a BTreeMap<String, String>,
}

fn append_scenes(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    scene_map: &BTreeMap<SceneId, SceneId>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut scene_names = project
        .scenes()
        .iter()
        .map(|scene| scene.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    for scene in incoming.scenes() {
        let name = unique_name(&scene.name, usize::MAX, |candidate| {
            scene_names.contains(&candidate.to_ascii_lowercase())
        })?;
        scene_names.insert(name.to_ascii_lowercase());
        if name != scene.name {
            report.renamed_scenes.push(RenamedEntity {
                source_id: scene.id,
                from: scene.name.clone(),
                to: name.clone(),
            });
        }
        let mut layers = scene.layers.clone();
        for layer in &mut layers {
            layer.source = match layer.source {
                SourceRef::Input(id) => SourceRef::Input(input_map[&id]),
                SourceRef::Scene(id) => SourceRef::Scene(scene_map[&id]),
            };
            // A key/fill key's matte input travels with the layer (SW-008).
            if let Some(fm_model::LayerKey::Fill(fill)) = &mut layer.key {
                fill.key_input = input_map[&fill.key_input];
            }
        }
        project.add_scene(Scene {
            id: scene_map[&scene.id],
            name,
            background: scene.background,
            layers,
            animation: scene.animation.clone(),
        });
    }

    Ok(())
}

fn append_inputs(
    project: &mut Project,
    incoming: &Project,
    maps: &IdMaps<'_>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut input_names = project
        .inputs()
        .iter()
        .map(|input| input.name.clone())
        .collect::<BTreeSet<_>>();
    for input in incoming.inputs() {
        let name = unique_name(&input.name, MAX_INPUT_NAME_BYTES, |candidate| {
            input_names.contains(candidate)
        })?;
        input_names.insert(name.clone());
        if name != input.name {
            report.renamed_inputs.push(RenamedEntity {
                source_id: input.id,
                from: input.name.clone(),
                to: name.clone(),
            });
        }
        let kind = match &input.kind {
            InputKind::Media { .. }
            | InputKind::Document(_)
            | InputKind::Image(_)
            | InputKind::Slideshow(_) => {
                let mut kind = input.kind.clone();
                kind.map_file_asset_uris(|uri| maps.uris.get(uri).cloned());
                if let InputKind::Slideshow(config) = &mut kind
                    && let fm_types::still::SlideshowSource::Folder { asset_uri } =
                        &mut config.source
                    && let Some(copy) = maps.folders.get(asset_uri.as_str())
                {
                    asset_uri.clone_from(copy);
                }
                kind
            }
            InputKind::Scene {
                scene_id,
                audio_source,
            } => InputKind::Scene {
                scene_id: maps.scenes[scene_id],
                audio_source: audio_source.map(|id| maps.inputs[&id]),
            },
            InputKind::Alias {
                target,
                crop,
                effects,
                opacity,
                mask,
            } => InputKind::Alias {
                target: maps.inputs[target],
                crop: *crop,
                effects: effects.clone(),
                opacity: *opacity,
                mask: *mask,
            },
            // Title assets keep their exact keys (see `append_title_assets`).
            InputKind::Color
            | InputKind::Device { .. }
            | InputKind::NetworkStream(_)
            | InputKind::Replay
            | InputKind::SystemAudio(_)
            | InputKind::ScreenCapture(_)
            | InputKind::Simulated(_)
            | InputKind::MixFeed(_)
            | InputKind::Title(_) => input.kind.clone(),
        };
        let id = maps.inputs[&input.id];
        project.add_input(fm_model::Input {
            id,
            name,
            kind,
            required_capabilities: input.required_capabilities.clone(),
        });
        if let Some(strip) = incoming.input_audio_strip(input.id) {
            project.set_input_audio_strip(id, strip);
        }
        // The strip label travels with the input; group numbers belong to
        // the incoming project's own groups, so membership does not.
        if let Some(label) = incoming.input_audio_label(input.id) {
            project.restore_input_audio_label(id, label.to_owned());
        }
    }
    // Media lists travel with their inputs, their files remapped (IN-006).
    let mut lists = project.media_lists().clone();
    for (input, list) in incoming.media_lists() {
        let mut list = list.clone();
        for item in &mut list.items {
            if let Some(uri) = maps.uris.get(&item.asset_uri) {
                item.asset_uri.clone_from(uri);
            }
        }
        lists.insert(maps.inputs[input], list);
    }
    project.set_media_lists(lists);

    Ok(())
}

/// Carries the source's input category list under fresh ids above the target
/// maximum and unique case-insensitive names, returning the id map.
fn append_input_categories(
    project: &mut Project,
    incoming: &Project,
    report: &mut AppendReport,
) -> Result<BTreeMap<InputCategoryId, InputCategoryId>, BundleError> {
    let mut next: Option<u32> = project
        .input_categories()
        .iter()
        .map(|category| category.id.get())
        .max()
        .map_or(Some(1), |max| max.checked_add(1));
    let mut taken = project
        .input_categories()
        .iter()
        .map(|category| category.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut category_map = BTreeMap::new();
    let mut categories = project.input_categories().to_vec();
    for source in incoming.input_categories() {
        if categories.len() >= MAX_INPUT_CATEGORIES {
            return Err(BundleError::AppendLimit {
                entity: "input categories",
                maximum: MAX_INPUT_CATEGORIES,
            });
        }
        let value = next.ok_or(BundleError::IdSpaceExhausted)?;
        next = value.checked_add(1);
        let id = InputCategoryId::new(value).ok_or(BundleError::IdSpaceExhausted)?;
        let name = unique_ci_name(&source.name, MAX_INPUT_CATEGORY_NAME_BYTES, &mut taken)?;
        if name != source.name {
            report.renamed_input_categories.push(RenamedEntity {
                source_id: source.id,
                from: source.name.clone(),
                to: name.clone(),
            });
        }
        category_map.insert(source.id, id);
        report.input_categories.push((source.id, id));
        categories.push(InputCategory { id, name });
    }
    project.restore_input_categories(categories);
    Ok(category_map)
}

/// Carries each appended input's persisted category, colour label, paused,
/// and closed state, remapping its category id.
fn append_input_lifecycles(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    category_map: &BTreeMap<InputCategoryId, InputCategoryId>,
) {
    for input in incoming.inputs() {
        let lifecycle = incoming.input_lifecycle(input.id);
        if lifecycle.is_default() {
            continue;
        }
        let Some(target) = input_map.get(&input.id) else {
            continue;
        };
        project.restore_input_lifecycle(
            *target,
            InputLifecycle {
                category: lifecycle.category.map(|category| category_map[&category]),
                color: lifecycle.color,
                paused: lifecycle.paused,
                closed: lifecycle.closed,
            },
        );
    }
}

/// Carries each appended title input's persisted runtime documents: its
/// timeline, canonical scoreboard, crawl, and data-binding preview state.
fn append_title_documents(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
) -> Result<(), BundleError> {
    let mut timelines = project.title_timelines().clone();
    for (input, timeline) in incoming.title_timelines() {
        if let Some(target) = input_map.get(input) {
            timelines.insert(*target, *timeline);
        }
    }
    project.set_title_timelines(timelines);

    let mut scoreboards = project.scoreboard_documents().clone();
    for (input, document) in incoming.scoreboard_documents() {
        if let Some(target) = input_map.get(input) {
            scoreboards.insert(*target, document.clone());
        }
    }
    if scoreboards.len() > MAX_SCOREBOARDS {
        return Err(BundleError::AppendLimit {
            entity: "title scoreboards",
            maximum: MAX_SCOREBOARDS,
        });
    }
    project.restore_scoreboards(scoreboards);

    let mut crawls = project.crawl_documents().clone();
    for (input, document) in incoming.crawl_documents() {
        if let Some(target) = input_map.get(input) {
            crawls.insert(*target, document.clone());
        }
    }
    if crawls.len() > MAX_CRAWLS {
        return Err(BundleError::AppendLimit {
            entity: "title crawls",
            maximum: MAX_CRAWLS,
        });
    }
    project.restore_crawls(crawls);

    let mut previews = project.preview_documents().clone();
    for (input, document) in incoming.preview_documents() {
        if let Some(target) = input_map.get(input) {
            previews.insert(*target, document.clone());
        }
    }
    if previews.len() > MAX_PREVIEW_STATES {
        return Err(BundleError::AppendLimit {
            entity: "title preview states",
            maximum: MAX_PREVIEW_STATES,
        });
    }
    project.restore_previews(previews);
    Ok(())
}

/// Adds the source's legacy audio bus graph under fresh target ids.
fn append_audio_buses(
    project: &mut Project,
    incoming: &Project,
    bus_map: &BTreeMap<BusId, BusId>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut taken = project
        .audio_buses()
        .iter()
        .map(|bus| bus.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    for bus in incoming.audio_buses() {
        let id = bus_map[&bus.id];
        let name = unique_ci_name(&bus.name, usize::MAX, &mut taken)?;
        if name != bus.name {
            report.renamed_audio_buses.push(RenamedEntity {
                source_id: bus.id,
                from: bus.name.clone(),
                to: name.clone(),
            });
        }
        let sends = bus
            .sends
            .iter()
            .map(|send| BusSend {
                destination: bus_map[&send.destination],
            })
            .collect();
        project.add_audio_bus(AudioBus { id, name, sends });
    }
    Ok(())
}

/// Adds the source's outputs under fresh target ids, remapping their scene
/// and audio-bus references and carrying per-output aux, mix-minus, and
/// Fade-to-Black settings.
#[allow(clippy::too_many_arguments)]
fn append_outputs(
    project: &mut Project,
    incoming: &Project,
    maps: &IdMaps<'_>,
    output_map: &BTreeMap<OutputId, OutputId>,
    bus_map: &BTreeMap<BusId, BusId>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut taken = project
        .outputs()
        .iter()
        .map(|output| output.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    for output in incoming.outputs() {
        let id = output_map[&output.id];
        let name = unique_ci_name(&output.name, usize::MAX, &mut taken)?;
        if name != output.name {
            report.renamed_outputs.push(RenamedEntity {
                source_id: output.id,
                from: output.name.clone(),
                to: name.clone(),
            });
        }
        project.add_output(fm_model::Output {
            id,
            name,
            video_source: maps.scenes[&output.video_source],
            audio_source: bus_map[&output.audio_source],
            startup: output.startup,
            required_capabilities: output.required_capabilities.clone(),
        });
    }
    for (&output, &bus) in incoming.output_aux_buses() {
        let Some(&target) = output_map.get(&output) else {
            continue;
        };
        let applied = project.set_output_aux_bus(target, Some(bus));
        debug_assert!(applied, "an appended output was just added");
    }
    for (&output, &input) in incoming.output_mix_minus() {
        let Some(&target) = output_map.get(&output) else {
            continue;
        };
        let applied = project.set_output_mix_minus(target, Some(maps.inputs[&input]));
        debug_assert!(applied, "an appended output and input were just added");
    }
    for &output in incoming.fade_to_black_excluded_outputs() {
        if let Some(&target) = output_map.get(&output) {
            project.set_fade_to_black_output(target, false);
        }
    }
    for (&output, &duration) in incoming.fade_to_black_output_durations() {
        if let Some(&target) = output_map.get(&output) {
            project.set_fade_to_black_output_duration(target, Some(duration));
        }
    }
    Ok(())
}

/// Adds the source's stream destinations under fresh target ids and names,
/// bound to the remapped outputs.
fn append_stream_targets(
    project: &mut Project,
    incoming: &Project,
    output_map: &BTreeMap<OutputId, OutputId>,
    next: &mut Option<NonZeroU128>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut taken = project
        .stream_targets()
        .iter()
        .map(|target| target.name().to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    for source in incoming.stream_targets() {
        if project.stream_targets().len() >= MAX_STREAM_TARGETS {
            return Err(BundleError::AppendLimit {
                entity: "stream targets",
                maximum: MAX_STREAM_TARGETS,
            });
        }
        let id = StreamTargetId::new(allocate(next)?);
        let name = unique_ci_name(source.name(), MAX_STREAM_TARGET_NAME_BYTES, &mut taken)?;
        let mut target = source.clone().rekey(id, output_map[&source.output()]);
        if name != source.name() {
            report.renamed_stream_targets.push(RenamedEntity {
                source_id: source.id(),
                from: source.name().to_owned(),
                to: name.clone(),
            });
            target.rename(name).map_err(BundleError::StreamTarget)?;
        }
        report.stream_targets.push((source.id(), id));
        project.add_stream_target(target);
    }
    Ok(())
}

/// Adds the source's Stinger slots under the lowest free target slot numbers,
/// remapping each slot's media input.
fn append_stingers(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) -> Result<BTreeMap<StingerSlotNumber, StingerSlotNumber>, BundleError> {
    let mut occupied = project
        .stingers()
        .iter()
        .map(|stinger| stinger.slot.number())
        .collect::<BTreeSet<_>>();
    let mut slot_map = BTreeMap::new();
    for source in incoming.stingers() {
        let Some(number) = (1..=u8::try_from(StingerSlotNumber::COUNT).unwrap_or(u8::MAX))
            .find(|number| !occupied.contains(number))
        else {
            return Err(BundleError::AppendLimit {
                entity: "Stinger slots",
                maximum: StingerSlotNumber::COUNT,
            });
        };
        occupied.insert(number);
        let slot = StingerSlotNumber::new(number).ok_or(BundleError::IdSpaceExhausted)?;
        slot_map.insert(source.slot, slot);
        report.stingers.push((source.slot, slot));
        project.set_stinger(StingerConfig {
            slot,
            media_input: input_map[&source.media_input],
            ..*source
        });
    }
    Ok(slot_map)
}

/// Carries the source's secondary mixes under free target numbers, remapping
/// their input and mix-to-mix references, and returns the source-number map.
fn append_secondary_mixes(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) -> Result<BTreeMap<MixNumber, MixNumber>, BundleError> {
    let mut occupied = project
        .secondary_mixes()
        .iter()
        .map(|mix| mix.number)
        .collect::<BTreeSet<_>>();
    let mut mix_map = BTreeMap::new();
    for mix in incoming.secondary_mixes() {
        let Some(number) = (2..=MAX_MIX_NUMBER)
            .filter_map(MixNumber::new)
            .find(|number| !occupied.contains(number))
        else {
            return Err(BundleError::AppendLimit {
                entity: "secondary mixes",
                maximum: MAX_SECONDARY_MIXES,
            });
        };
        occupied.insert(number);
        mix_map.insert(mix.number, number);
        report.secondary_mixes.push((mix.number, number));
    }
    if incoming.secondary_mixes().is_empty() {
        return Ok(mix_map);
    }
    let remap_source = |source: SecondaryMixSource| match source {
        SecondaryMixSource::Input(input) => SecondaryMixSource::Input(input_map[&input]),
        SecondaryMixSource::Mix(number) if number.is_main() => SecondaryMixSource::Mix(number),
        SecondaryMixSource::Mix(number) => {
            SecondaryMixSource::Mix(mix_map.get(&number).copied().unwrap_or(number))
        }
    };
    let mut configs = project.secondary_mixes().to_vec();
    for mix in incoming.secondary_mixes() {
        configs.push(SecondaryMixConfig {
            number: mix_map[&mix.number],
            name: mix.name.clone(),
            mode: mix.mode,
            program: remap_source(mix.program),
            preview: mix.preview.map(remap_source),
        });
    }
    configs.sort_by_key(|mix| mix.number);
    project.restore_secondary_mixes(configs);
    Ok(mix_map)
}

fn remap_mix_number(number: u8, mix_map: &BTreeMap<MixNumber, MixNumber>) -> u8 {
    if number == MixNumber::MAIN.number() {
        return number;
    }
    MixNumber::new(number)
        .and_then(|number| mix_map.get(&number).copied())
        .map_or(number, MixNumber::number)
}

fn remap_logical_cell(
    cell: LogicalMultiViewCell,
    maps: &IdMaps<'_>,
    slot_map: &BTreeMap<LogicalOutputSlot, LogicalOutputSlot>,
    mix_map: &BTreeMap<MixNumber, MixNumber>,
) -> LogicalMultiViewCell {
    match cell {
        LogicalMultiViewCell::Program => LogicalMultiViewCell::Program,
        LogicalMultiViewCell::Preview => LogicalMultiViewCell::Preview,
        LogicalMultiViewCell::Input(input) => LogicalMultiViewCell::Input(maps.inputs[&input]),
        LogicalMultiViewCell::Mix(mix) => LogicalMultiViewCell::Mix(remap_mix_number(mix, mix_map)),
        LogicalMultiViewCell::Output(slot) => LogicalMultiViewCell::Output(slot_map[&slot]),
    }
}

/// Carries the source's logical outputs into free slots, remapping their
/// outputs, inputs, mixes, multiviews, audio buses, and output-slot cells.
#[allow(clippy::too_many_arguments)]
fn append_logical_outputs(
    project: &mut Project,
    incoming: &Project,
    maps: &IdMaps<'_>,
    output_map: &BTreeMap<OutputId, OutputId>,
    bus_map: &BTreeMap<BusId, BusId>,
    mix_map: &BTreeMap<MixNumber, MixNumber>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let mut occupied = project
        .logical_outputs()
        .iter()
        .map(|config| config.slot)
        .collect::<BTreeSet<_>>();
    let mut slot_map = BTreeMap::new();
    for config in incoming.logical_outputs() {
        let Some(slot) = LogicalOutputSlot::ALL
            .into_iter()
            .find(|slot| !occupied.contains(slot))
        else {
            return Err(BundleError::AppendLimit {
                entity: "logical outputs",
                maximum: MAX_LOGICAL_OUTPUTS,
            });
        };
        occupied.insert(slot);
        slot_map.insert(config.slot, slot);
        report.logical_outputs.push((config.slot, slot));
    }
    if incoming.logical_outputs().is_empty() {
        return Ok(());
    }
    let mut configs = project.logical_outputs().to_vec();
    for config in incoming.logical_outputs() {
        let source = match &config.source {
            LogicalOutputSource::Program => LogicalOutputSource::Program,
            LogicalOutputSource::Preview => LogicalOutputSource::Preview,
            LogicalOutputSource::Input(input) => LogicalOutputSource::Input(maps.inputs[input]),
            LogicalOutputSource::Mix(mix) => {
                LogicalOutputSource::Mix(remap_mix_number(*mix, mix_map))
            }
            LogicalOutputSource::MultiView(cells) => LogicalOutputSource::MultiView(
                cells
                    .iter()
                    .map(|cell| remap_logical_cell(*cell, maps, &slot_map, mix_map))
                    .collect(),
            ),
        };
        let audio = match config.audio {
            LogicalAudioMap::Bus(bus) => LogicalAudioMap::Bus(bus_map[&bus]),
            other => other,
        };
        configs.push(LogicalOutputConfig {
            slot: slot_map[&config.slot],
            output: output_map[&config.output],
            source,
            overlays: config.overlays,
            audio,
        });
    }
    configs.sort_by_key(|config| config.slot);
    project.restore_logical_outputs(configs);
    Ok(())
}

/// Carries the source's fullscreen display outputs into free slots, remapping
/// project-output sources. A display whose selector conflicts with the target
/// (or that finds no free slot) is left behind and counted.
fn append_display_outputs(
    project: &mut Project,
    incoming: &Project,
    output_map: &BTreeMap<OutputId, OutputId>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    for (&source_slot, source) in incoming.display_outputs() {
        let mapped = DisplayOutputConfig {
            display: source.display.clone(),
            source: match source.source {
                DisplayOutputSource::Output(output) => {
                    DisplayOutputSource::Output(output_map[&output])
                }
                other => other,
            },
            mode: source.mode,
            scaling: source.scaling,
            hdr: source.hdr,
        };
        let mut placed = None;
        for slot in std::iter::once(source_slot).chain(
            DisplayOutputSlot::ALL
                .into_iter()
                .filter(|slot| *slot != source_slot),
        ) {
            if project.display_output(slot).is_some() {
                continue;
            }
            match project.set_display_output(slot, mapped.clone()) {
                Ok(_) => {
                    placed = Some(slot);
                    break;
                }
                // A display selector conflict applies to every slot.
                Err(fm_model::SetDisplayOutputError::DisplayInUse { .. }) => break,
                Err(error) => return Err(BundleError::DisplayOutput(error)),
            }
        }
        if let Some(slot) = placed {
            report.display_outputs.push((source_slot, slot));
        } else {
            report.skipped.display_outputs += 1;
        }
    }
    Ok(())
}

/// Appends the source's animation preset library under fresh ids and unique
/// names.
fn append_animation_presets(
    project: &mut Project,
    incoming: &Project,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    if incoming.animation_presets().is_empty() {
        return Ok(());
    }
    let mut library = project.animation_presets().clone();
    for preset in incoming.animation_presets().presets() {
        if library.len() >= MAX_PROJECT_ANIMATION_PRESETS {
            return Err(BundleError::AppendLimit {
                entity: "animation presets",
                maximum: MAX_PROJECT_ANIMATION_PRESETS,
            });
        }
        let id = library.next_id().ok_or(BundleError::IdSpaceExhausted)?;
        let name = unique_name(&preset.name, MAX_ANIMATION_PRESET_NAME_BYTES, |candidate| {
            library.by_name(candidate).is_some()
        })?;
        if name != preset.name {
            report.renamed_animation_presets.push(RenamedEntity {
                source_id: preset.id,
                from: preset.name.clone(),
                to: name.clone(),
            });
        }
        library
            .insert(
                None,
                UserAnimationPreset {
                    id,
                    name,
                    phase: preset.phase,
                    motion: preset.motion.clone(),
                },
            )
            .map_err(BundleError::AnimationPreset)?;
        report.animation_presets.push((preset.id, id));
    }
    project.set_animation_presets(library);
    Ok(())
}

/// Carries non-default source transition favourites when the target still
/// has its defaults, remapping Stinger effects to appended Stinger slots.
fn append_transition_favorites(
    project: &mut Project,
    incoming: &Project,
    stinger_map: &BTreeMap<StingerSlotNumber, StingerSlotNumber>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let source = incoming.transition_favorites();
    if *source == TransitionFavorites::default() {
        return Ok(());
    }
    if *project.transition_favorites() != TransitionFavorites::default() {
        report.skipped.transition_favorites = true;
        return Ok(());
    }
    let mut slots = Vec::with_capacity(TRANSITION_FAVORITE_COUNT);
    for favorite in source.slots() {
        let effect = match favorite.effect() {
            TransitionEffect::Stinger(slot) => {
                TransitionEffect::Stinger(stinger_map.get(&slot).copied().unwrap_or(slot))
            }
            other => other,
        };
        slots.push(
            TransitionFavorite::new(effect, favorite.duration_frames())
                .map_err(BundleError::TransitionFavorite)?,
        );
    }
    let slots: [TransitionFavorite; TRANSITION_FAVORITE_COUNT] = slots
        .try_into()
        .map_err(|_| BundleError::IdSpaceExhausted)?;
    project.set_transition_favorites(TransitionFavorites::new(slots));
    Ok(())
}

/// Adds the source's alert rule settings the target does not configure;
/// a target setting for the same rule wins and conflicts are counted.
fn append_alert_rules(project: &mut Project, incoming: &Project, report: &mut AppendReport) {
    if incoming.alert_rules().is_empty() {
        return;
    }
    let mut settings: Vec<AlertRuleSetting> = project.alert_rules().to_vec();
    for &setting in incoming.alert_rules() {
        if settings.iter().any(|kept| kept.rule == setting.rule) {
            report.skipped.alert_rules += 1;
            continue;
        }
        settings.push(setting);
    }
    settings.sort_by_key(|setting| setting.rule);
    project.restore_alert_rules(settings);
}

/// Carries a non-default source `LiveLAN` configuration when the target still
/// has defaults, remapping its project-output source.
fn append_live_lan(
    project: &mut Project,
    incoming: &Project,
    output_map: &BTreeMap<OutputId, OutputId>,
    report: &mut AppendReport,
) {
    let source = incoming.live_lan();
    if *source == LiveLanConfig::default() {
        return;
    }
    if *project.live_lan() != LiveLanConfig::default() {
        report.skipped.live_lan = true;
        return;
    }
    let mapped = LiveLanConfig {
        enabled: source.enabled,
        source: match source.source {
            LiveLanSource::Program => LiveLanSource::Program,
            LiveLanSource::Output(output) => LiveLanSource::Output(output_map[&output]),
        },
        max_viewers: source.max_viewers,
        pin: source.pin.clone(),
    };
    project.restore_live_lan(mapped);
}

/// Appends the source playlist's entries under fresh ids, remapping entry
/// inputs and Stinger transition slots, and carries its loop mode when the
/// target playlist has no entries. Target playback state stays untouched.
fn append_playlist(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    stinger_map: &BTreeMap<StingerSlotNumber, StingerSlotNumber>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let source = incoming.playlist();
    let target_had_entries = !project.playlist().entries.is_empty();
    if source.entries.is_empty() && source.loop_mode == PlaylistLoop::Off {
        return Ok(());
    }
    let mut playlist = project.playlist().clone();
    let mut next_id = playlist
        .entries
        .iter()
        .map(|entry| entry.id)
        .max()
        .map_or(Some(1), |max| max.checked_add(1));
    for entry in &source.entries {
        if playlist.entries.len() >= MAX_PLAYLIST_ENTRIES {
            return Err(BundleError::AppendLimit {
                entity: "playlist entries",
                maximum: MAX_PLAYLIST_ENTRIES,
            });
        }
        let id = next_id.ok_or(BundleError::IdSpaceExhausted)?;
        next_id = id.checked_add(1);
        let stinger_slot = entry.transition.stinger_slot.map(|slot| {
            StingerSlotNumber::new(slot)
                .and_then(|slot| stinger_map.get(&slot).copied())
                .map_or(slot, StingerSlotNumber::number)
        });
        playlist.entries.push(PlaylistEntry {
            id,
            input: input_map[&entry.input],
            duration_frames: entry.duration_frames,
            follow_media: entry.follow_media,
            transition: PlaylistTransition {
                kind: entry.transition.kind,
                duration_frames: entry.transition.duration_frames,
                stinger_slot,
            },
            enabled: entry.enabled,
        });
        report.playlist_entries.push((entry.id, id));
    }
    if !target_had_entries {
        playlist.loop_mode = source.loop_mode;
    } else if source.loop_mode != PlaylistLoop::Off && source.loop_mode != playlist.loop_mode {
        report.skipped.playlist_loop = true;
    }
    project.set_playlist(playlist);
    Ok(())
}

/// Carries non-default source replay settings when the target has defaults,
/// remapping their recorded input angles.
fn append_replay_settings(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) {
    let source = incoming.replay();
    if *source == ReplaySettings::default() {
        return;
    }
    if *project.replay() != ReplaySettings::default() {
        report.skipped.replay_settings = true;
        return;
    }
    project.restore_replay(ReplaySettings {
        sources: source
            .sources
            .iter()
            .map(|input| input_map[input])
            .collect(),
        retention_seconds: source.retention_seconds,
        storage_root: source.storage_root.clone(),
        auto_return: source.auto_return,
        transition: source.transition,
    });
}

/// Appends the source's highlight reels under fresh ids, remapping clip
/// angles.
fn append_reels(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    if incoming.reels().is_empty() {
        return Ok(());
    }
    let mut reels = project.reels().to_vec();
    let mut next_id = reels
        .iter()
        .map(|reel| reel.id)
        .max()
        .map_or(Some(1), |max| max.checked_add(1));
    for reel in incoming.reels() {
        if reels.len() >= MAX_REELS {
            return Err(BundleError::AppendLimit {
                entity: "highlight reels",
                maximum: MAX_REELS,
            });
        }
        let id = next_id.ok_or(BundleError::IdSpaceExhausted)?;
        next_id = id.checked_add(1);
        let clips = reel
            .clips
            .iter()
            .map(|clip| ReelClip {
                angle: input_map[&clip.angle],
                ..*clip
            })
            .collect();
        reels.push(ReelSpec {
            id,
            name: reel.name.clone(),
            clips,
            music: reel.music.clone(),
        });
        report.reels.push((reel.id, id));
    }
    project.restore_reels(reels);
    Ok(())
}

/// Appends the source's named scripts under fresh ids and unique names.
fn append_scripts(
    project: &mut Project,
    incoming: &Project,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    if incoming.scripts().is_empty() {
        return Ok(());
    }
    let mut scripts = project.scripts().to_vec();
    let mut taken = scripts
        .iter()
        .map(|script| script.name.clone())
        .collect::<BTreeSet<_>>();
    let mut next_id = scripts
        .iter()
        .map(|script| script.id)
        .max()
        .map_or(Some(1), |max| max.checked_add(1));
    for script in incoming.scripts() {
        if scripts.len() >= MAX_SCRIPTS {
            return Err(BundleError::AppendLimit {
                entity: "scripts",
                maximum: MAX_SCRIPTS,
            });
        }
        let id = next_id.ok_or(BundleError::IdSpaceExhausted)?;
        next_id = id.checked_add(1);
        let name = unique_name(&script.name, MAX_SCRIPT_NAME_BYTES, |candidate| {
            taken.contains(candidate)
        })?;
        if name != script.name {
            report.renamed_scripts.push(RenamedEntity {
                source_id: script.id,
                from: script.name.clone(),
                to: name.clone(),
            });
        }
        taken.insert(name.clone());
        scripts.push(Script {
            id,
            name,
            source: script.source.clone(),
        });
        report.scripts.push((script.id, id));
    }
    project.set_scripts(scripts);
    Ok(())
}

/// Appends the source's production clocks, suffixing names that clash with
/// the target or with another source clock, and remapping media-remaining
/// inputs. Returns each source clock name's target name.
fn append_production_clocks(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) -> Result<BTreeMap<String, String>, BundleError> {
    if incoming.production_clocks().is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut clocks = project.production_clocks().to_vec();
    let target_names = clocks
        .iter()
        .map(|clock| clock.name.clone())
        .collect::<BTreeSet<_>>();
    let source_names = incoming
        .production_clocks()
        .iter()
        .map(|clock| clock.name.clone())
        .collect::<BTreeSet<_>>();
    let mut assigned = target_names.clone();
    let mut clock_map = BTreeMap::new();
    for clock in incoming.production_clocks() {
        if clocks.len() >= MAX_PROJECT_CLOCKS {
            return Err(BundleError::AppendLimit {
                entity: "production clocks",
                maximum: MAX_PROJECT_CLOCKS,
            });
        }
        let name = if target_names.contains(&clock.name) {
            unique_clock_name(&clock.name, &target_names, &source_names, &assigned)?
        } else {
            clock.name.clone()
        };
        if name != clock.name {
            report.renamed_production_clocks.push(RenamedEntity {
                source_id: clock.name.clone(),
                from: clock.name.clone(),
                to: name.clone(),
            });
        }
        assigned.insert(name.clone());
        clock_map.insert(clock.name.clone(), name.clone());
        report
            .production_clocks
            .push((clock.name.clone(), name.clone()));
        let mut kind = clock.kind.clone();
        if let ProjectClockKind::MediaRemaining { input, .. } = &mut kind {
            *input = (*input).map(|input| input_map[&input]);
        }
        clocks.push(ProjectClock { name, kind });
    }
    project.restore_production_clocks(clocks);
    Ok(clock_map)
}

/// `name`, then `name-2`, `name-3`, ... using only production-clock name
/// characters, avoiding target clocks, source clock names, and assigned
/// names.
fn unique_clock_name(
    name: &str,
    target_names: &BTreeSet<String>,
    source_names: &BTreeSet<String>,
    assigned: &BTreeSet<String>,
) -> Result<String, BundleError> {
    for attempt in 2..=MAX_NAME_SUFFIX {
        let suffix = format!("-{attempt}");
        let mut end = name
            .len()
            .min(MAX_PROJECT_CLOCK_NAME_LEN.saturating_sub(suffix.len()));
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = format!("{}{suffix}", &name[..end]);
        if !target_names.contains(&candidate)
            && !source_names.contains(&candidate)
            && !assigned.contains(&candidate)
        {
            return Ok(candidate);
        }
    }
    Err(BundleError::NoAvailableKey {
        key: name.to_owned(),
    })
}

/// Appends the source's cue lists under fresh list ids, remapping every
/// action's input, script, stream destination, Stinger effect, and clock
/// name reference. Cue ids stay local to their new list; run state resets.
struct CueRemap<'a> {
    inputs: &'a BTreeMap<InputId, InputId>,
    scripts: &'a BTreeMap<u64, u64>,
    streams: &'a BTreeMap<StreamTargetId, StreamTargetId>,
    stingers: &'a BTreeMap<StingerSlotNumber, StingerSlotNumber>,
    clocks: &'a BTreeMap<String, String>,
}

fn append_cue_lists(
    project: &mut Project,
    incoming: &Project,
    remap: &CueRemap<'_>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    if incoming.cue_lists().is_empty() {
        return Ok(());
    }
    let mut lists = project.cue_lists().to_vec();
    let mut next_list = lists
        .iter()
        .map(|list| list.id)
        .max()
        .map_or(Some(1), |max| {
            max.checked_add(1).filter(|id| *id != u64::MAX)
        });
    for list in incoming.cue_lists() {
        if lists.len() >= MAX_CUE_LISTS {
            return Err(BundleError::AppendLimit {
                entity: "cue lists",
                maximum: MAX_CUE_LISTS,
            });
        }
        let id = next_list.ok_or(BundleError::IdSpaceExhausted)?;
        next_list = id.checked_add(1).filter(|id| *id != u64::MAX);
        let mut cues = Vec::with_capacity(list.cues.len());
        for cue in &list.cues {
            let actions = cue
                .actions
                .iter()
                .map(|action| remap_cue_action(action, remap))
                .collect();
            cues.push(Cue {
                id: cue.id,
                name: cue.name.clone(),
                actions,
                auto_follow: cue.auto_follow,
            });
        }
        lists.push(CueList {
            id,
            name: list.name.clone(),
            cues,
            state: CueRunState::default(),
        });
        report.cue_lists.push((list.id, id));
    }
    project.set_cue_lists(lists);
    Ok(())
}

fn remap_cue_action(action: &CueAction, remap: &CueRemap<'_>) -> CueAction {
    let action = match action
        .try_map_input(|target| Ok::<_, Infallible>(target.map(|input| remap.inputs[&input])))
    {
        Ok(action) => action,
        Err(never) => match never {},
    };
    match action {
        CueAction::Take {
            input,
            effect,
            duration_frames,
        } => CueAction::Take {
            input,
            effect: match effect {
                TransitionEffect::Stinger(slot) => {
                    TransitionEffect::Stinger(remap.stingers.get(&slot).copied().unwrap_or(slot))
                }
                other => other,
            },
            duration_frames,
        },
        CueAction::Stream { target, start } => CueAction::Stream {
            target: remap.streams.get(&target).copied().unwrap_or(target),
            start,
        },
        CueAction::RunScript { script } => CueAction::RunScript {
            script: remap.scripts.get(&script).copied().unwrap_or(script),
        },
        CueAction::Clock { name, operation } => CueAction::Clock {
            name: remap.clocks.get(&name).cloned().unwrap_or(name),
            operation,
        },
        other => other,
    }
}

/// Appends the source's shortcuts under fresh ids, remapping cues, scripts,
/// and shortcut actions' references. A shortcut whose key or OSC name
/// clashes with a target shortcut is left behind and counted.
fn append_shortcuts(
    project: &mut Project,
    incoming: &Project,
    remap: &CueRemap<'_>,
    cue_list_map: &BTreeMap<u64, u64>,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    if incoming.shortcuts().is_empty() {
        return Ok(());
    }
    let mut shortcuts = project.shortcuts().to_vec();
    let mut next_id = shortcuts
        .iter()
        .map(|shortcut| shortcut.id)
        .max()
        .map_or(Some(1), |max| max.checked_add(1));
    for shortcut in incoming.shortcuts() {
        let clashes = shortcuts.iter().any(|existing| {
            shortcut
                .key
                .as_ref()
                .zip(existing.key.as_ref())
                .is_some_and(|(key, existing)| key.clashes(existing))
                || (shortcut.osc.is_some() && shortcut.osc.as_deref() == existing.osc.as_deref())
        });
        if clashes {
            report.skipped.shortcuts += 1;
            continue;
        }
        if shortcuts.len() >= MAX_SHORTCUTS {
            return Err(BundleError::AppendLimit {
                entity: "shortcuts",
                maximum: MAX_SHORTCUTS,
            });
        }
        let id = next_id.ok_or(BundleError::IdSpaceExhausted)?;
        next_id = id.checked_add(1);
        let action = match &shortcut.action {
            ShortcutAction::Actions(actions) => ShortcutAction::Actions(
                actions
                    .iter()
                    .map(|action| remap_cue_action(action, remap))
                    .collect(),
            ),
            ShortcutAction::Cue { list, operation } => ShortcutAction::Cue {
                list: cue_list_map.get(list).copied().unwrap_or(*list),
                operation: *operation,
            },
            ShortcutAction::Script { script } => ShortcutAction::Script {
                script: remap.scripts.get(script).copied().unwrap_or(*script),
            },
        };
        shortcuts.push(Shortcut {
            id,
            name: shortcut.name.clone(),
            enabled: shortcut.enabled,
            key: shortcut.key.clone(),
            osc: shortcut.osc.clone(),
            action,
        });
        report.shortcuts.push((shortcut.id, id));
    }
    project.set_shortcuts(shortcuts);
    Ok(())
}

/// Carries the source's PTZ preset virtual-input document, merging its
/// entries into the target's registry when both define one. A target entry
/// with the same camera and preset id wins and is counted.
fn append_ptz_presets(
    project: &mut Project,
    incoming: &Project,
    report: &mut AppendReport,
) -> Result<(), BundleError> {
    let Some(source_document) = incoming.ptz_presets_document() else {
        return Ok(());
    };
    let Some(target_document) = project.ptz_presets_document() else {
        project.restore_ptz_presets(Some(source_document.to_owned()));
        return Ok(());
    };
    let mut inputs = fm_ptz::PresetVirtualInputs::from_document(target_document)
        .map_err(BundleError::PtzPresets)?;
    let source = fm_ptz::PresetVirtualInputs::from_document(source_document)
        .map_err(BundleError::PtzPresets)?;
    for input in source.list() {
        if inputs.get(&input.id).is_some() {
            report.skipped.ptz_presets += 1;
            continue;
        }
        match inputs.insert(input.clone()) {
            Ok(()) => {}
            Err(fm_ptz::PresetVirtualInputError::TooMany) => {
                return Err(BundleError::AppendLimit {
                    entity: "PTZ preset virtual inputs",
                    maximum: fm_ptz::MAX_PRESET_VIRTUAL_INPUTS,
                });
            }
            Err(error) => {
                return Err(BundleError::PtzPresets(
                    fm_ptz::PresetVirtualInputDocumentError::Invalid(error),
                ));
            }
        }
    }
    project
        .set_ptz_presets_document(inputs.to_document())
        .map_err(BundleError::PtzPresetsDocument)?;
    Ok(())
}

/// Carries the source's main mix when the target has none; otherwise the
/// target's own mix stays and the source's is reported skipped.
fn append_main_mix(
    project: &mut Project,
    incoming: &Project,
    input_map: &BTreeMap<InputId, InputId>,
    report: &mut AppendReport,
) {
    let Some(main_mix) = incoming.main_mix() else {
        return;
    };
    if project.main_mix().is_some() {
        report.skipped.main_mix = true;
        return;
    }
    project.set_main_mix(fm_model::MainMix::new(
        input_map[&main_mix.desired_program],
        input_map[&main_mix.desired_preview],
    ));
}

fn next_id(existing: impl Iterator<Item = NonZeroU128>) -> Option<NonZeroU128> {
    existing
        .max()
        .map_or(NonZeroU128::new(1), |max| max.checked_add(1))
}

fn allocate(next: &mut Option<NonZeroU128>) -> Result<NonZeroU128, BundleError> {
    let id = next.ok_or(BundleError::IdSpaceExhausted)?;
    *next = id.checked_add(1);
    Ok(id)
}

/// `name` made unique case-insensitively against `taken`, then recorded in
/// it. Case-insensitive names keep at most their folded key.
fn unique_ci_name(
    name: &str,
    max_bytes: usize,
    taken: &mut BTreeSet<String>,
) -> Result<String, BundleError> {
    let unique = unique_name(name, max_bytes, |candidate| {
        taken.contains(&candidate.to_ascii_lowercase())
    })?;
    taken.insert(unique.to_ascii_lowercase());
    Ok(unique)
}

/// `name`, then `name (2)`, `name (3)`, ... truncating the base on a char
/// boundary so the result fits in `max_bytes`.
fn unique_name(
    name: &str,
    max_bytes: usize,
    taken: impl Fn(&str) -> bool,
) -> Result<String, BundleError> {
    if !taken(name) {
        return Ok(name.to_owned());
    }
    for attempt in 2..=MAX_NAME_SUFFIX {
        let suffix = format!(" ({attempt})");
        let mut end = name.len().min(max_bytes.saturating_sub(suffix.len()));
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = format!("{}{suffix}", &name[..end]);
        if !taken(&candidate) {
            return Ok(candidate);
        }
    }
    Err(BundleError::NoAvailableKey {
        key: name.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_suffix_and_respect_byte_limit() {
        let taken = ["Cam", "Cam (2)"];
        assert_eq!(
            unique_name("Cam", 128, |name| taken.contains(&name)).unwrap(),
            "Cam (3)"
        );
        assert_eq!(unique_name("New", 128, |_| false).unwrap(), "New");
        let long = "é".repeat(64); // 128 bytes
        let renamed = unique_name(&long, 128, |name| name == long).unwrap();
        assert!(renamed.len() <= 128);
        assert!(renamed.ends_with(" (2)"));
    }

    #[test]
    fn id_allocation_reports_exhaustion() {
        let mut next = next_id([NonZeroU128::MAX].into_iter());
        assert!(matches!(
            allocate(&mut next),
            Err(BundleError::IdSpaceExhausted)
        ));
        let mut next = next_id(std::iter::empty());
        assert_eq!(allocate(&mut next).unwrap().get(), 1);
        assert_eq!(allocate(&mut next).unwrap().get(), 2);
    }
}
