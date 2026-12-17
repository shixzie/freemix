//! Title inputs: live field state, title take/off-air, and their refusals.

use core::num::NonZeroU128;

use fm_clock::ClockDomainId;
use fm_command::{CommandEnvelope, IdempotencyKey, Rejection, RejectionCode};
use fm_engine::{
    EditLockScope, Engine, EngineCommand, EngineCommandKind, EngineCommandOutcome,
    EngineCrawlOperation, EngineEvent, EngineScoreboardClock, EngineScoreboardExpiry,
    EngineScoreboardOperation, EngineScoreboardPreset, EngineTitle, EngineTitlePreviewOperation,
    EngineTitlePreviewPolicy, ShowError, ShowState, TitleAirRequirement, TitleRejectionKind,
};
use fm_switcher::{OverlayChannelId, OverlayTransitionKind};
use fm_titles::{
    Alignment, Bounds, Color, Element, ElementId, ElementKind, FieldDefinition, FieldId,
    FieldValue, ImageSource, MAX_TITLE_CONTENT_BYTES, MAX_TITLE_TEXT_CHARS, Style, TemplateId,
    TitleFieldSet, TitleTemplate,
};
use fm_types::{FrameRate, InputId};

const PROGRAM: u128 = 1;
const PREVIEW: u128 = 2;
const TITLE: u128 = 3;
const OTHER_TITLE: u128 = 4;
const PLAIN: u128 = 5;

const NAME: u128 = 1;
const FILL: u128 = 2;
const LOGO: u128 = 3;
const SCORE: u128 = 4;

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn field(value: u128) -> FieldId {
    FieldId::new(NonZeroU128::new(value).unwrap())
}

fn channel(number: u8) -> OverlayChannelId {
    OverlayChannelId::new(number).unwrap()
}

fn definition(id: u128, default: FieldValue) -> FieldDefinition {
    FieldDefinition {
        id: field(id),
        name: format!("field-{id}"),
        default,
        exposed: true,
    }
}

/// A lower third drawn as one rectangle whose fill is a color field, so no
/// font is needed anywhere.
fn template() -> TitleTemplate {
    TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(9).unwrap()),
        name: "Lower third".into(),
        width: 64,
        height: 16,
        background: Color::TRANSPARENT,
        fields: vec![
            definition(NAME, FieldValue::Text(String::new())),
            definition(FILL, FieldValue::Color(Color::BLACK)),
            definition(
                LOGO,
                FieldValue::Image(ImageSource::new("asset://logo.png")),
            ),
            definition(SCORE, FieldValue::Number(0)),
        ],
        elements: vec![Element {
            id: ElementId::new(NonZeroU128::new(1).unwrap()),
            name: "bar".into(),
            bounds: Bounds {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            z_index: 0,
            visible: true,
            style: Style {
                fill: Color::BLACK,
                background: None,
                opacity: 255,
                font: None,
                alignment: Alignment::default(),
                ..Style::default()
            },
            color_field: Some(field(FILL)),
            kind: ElementKind::Rectangle,
        }],
        animation: fm_titles::TitleAnimation::default(),
    }
}

fn title() -> EngineTitle {
    EngineTitle::new(
        "Lower third",
        TitleFieldSet::from_template(&template()).unwrap(),
    )
}

fn show() -> ShowState {
    let mut show = ShowState::new(
        "title show",
        (1..=PLAIN)
            .map(|value| (input(value), format!("Input {value}")))
            .collect(),
        input(PROGRAM),
        input(PREVIEW),
    )
    .unwrap();
    show.set_title(input(TITLE), title()).unwrap();
    show.set_title(input(OTHER_TITLE), title()).unwrap();
    show
}

fn engine_with(show: ShowState) -> Engine {
    Engine::new(
        show,
        FrameRate::new(25, 1).unwrap(),
        ClockDomainId::new(NonZeroU128::new(100).unwrap()),
    )
}

fn engine() -> Engine {
    engine_with(show())
}

fn envelope(key: &str, command: EngineCommand) -> CommandEnvelope<EngineCommand> {
    CommandEnvelope::new(format!("command-{key}"), IdempotencyKey::new(key), command)
}

fn execute(engine: &mut Engine, key: &str, command: EngineCommand) -> EngineCommandOutcome {
    engine.execute(envelope(key, command), 0).unwrap()
}

/// Executes one command and realizes it with a single tick.
fn run(engine: &mut Engine, key: &str, command: EngineCommand) -> EngineCommandOutcome {
    let outcome = execute(engine, key, command);
    engine.tick().unwrap();
    outcome
}

fn ticks(engine: &mut Engine, count: usize) {
    for _ in 0..count {
        engine.tick().unwrap();
    }
}

fn text(value: &str) -> FieldValue {
    FieldValue::Text(value.to_owned())
}

fn set(
    base_revision: u64,
    require: TitleAirRequirement,
    fields: Vec<(FieldId, FieldValue)>,
) -> EngineCommand {
    set_on(TITLE, base_revision, require, fields)
}

fn set_on(
    title: u128,
    base_revision: u64,
    require: TitleAirRequirement,
    fields: Vec<(FieldId, FieldValue)>,
) -> EngineCommand {
    EngineCommand::SetTitleFields {
        input: input(title),
        base_revision,
        require,
        fields,
    }
}

fn save(base_revision: u64, fields: Vec<(FieldId, FieldValue)>) -> EngineCommand {
    set(base_revision, TitleAirRequirement::OffAir, fields)
}

fn update(base_revision: u64, fields: Vec<(FieldId, FieldValue)>) -> EngineCommand {
    set(base_revision, TitleAirRequirement::OnAir, fields)
}

fn take(on: u8, base_revision: u64, fields: Vec<(FieldId, FieldValue)>) -> EngineCommand {
    EngineCommand::TakeTitle {
        input: input(TITLE),
        channel: channel(on),
        base_revision,
        fields,
    }
}

fn off_air(title: u128) -> EngineCommand {
    EngineCommand::TitleOffAir {
        input: input(title),
    }
}

fn rejection(outcome: &EngineCommandOutcome) -> &Rejection {
    &outcome
        .receipt
        .rejected()
        .expect("command should be rejected")
        .rejection
}

/// Asserts a title refusal with its stable code, receipt code, and field.
fn assert_refused(
    outcome: &EngineCommandOutcome,
    kind: TitleRejectionKind,
    code: RejectionCode,
    field_name: &str,
) {
    let rejection = rejection(outcome);
    assert_eq!(
        TitleRejectionKind::of(rejection),
        Some(kind),
        "{rejection:?}"
    );
    assert_eq!(rejection.fields[0].code, kind.code());
    assert_eq!(rejection.code, code, "{rejection:?}");
    assert_eq!(rejection.fields[0].field, field_name, "{rejection:?}");
}

fn assert_accepted(outcome: &EngineCommandOutcome) {
    assert!(
        outcome.receipt.accepted().is_some(),
        "expected acceptance, got {:?}",
        outcome.receipt
    );
}

fn payloads(outcome: &EngineCommandOutcome) -> Vec<EngineEvent> {
    outcome
        .events
        .iter()
        .map(|event| event.payload.clone())
        .collect()
}

fn fields(engine: &Engine, title: u128) -> &TitleFieldSet {
    &engine.show().title(input(title)).unwrap().fields
}

fn revision(engine: &Engine) -> u64 {
    fields(engine, TITLE).revision()
}

fn desired_shows(engine: &Engine, on: u8) -> bool {
    let overlay = engine.show().desired_switcher().overlay(channel(on));
    overlay.is_active() && overlay.source() == Some(input(TITLE))
}

fn realized_shows(engine: &Engine, on: u8) -> bool {
    let overlay = engine.realized_switcher().overlay(channel(on));
    overlay.is_active() && overlay.source() == Some(input(TITLE))
}

fn fade_overlay(engine: &mut Engine, key: &str, on: u8, duration_frames: u32) {
    assert_accepted(&run(
        engine,
        key,
        EngineCommand::ConfigureOverlayTransition {
            channel: channel(on),
            transition: OverlayTransitionKind::Fade,
            duration_frames,
        },
    ));
}

#[test]
fn show_state_hosts_titles_only_for_its_inputs_and_drops_them_with_the_input() {
    let mut show = show();
    assert_eq!(
        show.titles().keys().copied().collect::<Vec<_>>(),
        vec![input(TITLE), input(OTHER_TITLE)]
    );
    assert_eq!(show.title(input(TITLE)).unwrap().name, "Lower third");
    assert!(show.title(input(PLAIN)).is_none());
    assert_eq!(
        show.set_title(input(99), title()),
        Err(ShowError::UnknownInput(input(99)))
    );

    let mut engine = engine_with(show.clone());
    assert_accepted(&run(
        &mut engine,
        "remove",
        EngineCommand::RemoveInput {
            input: input(OTHER_TITLE),
        },
    ));
    assert!(engine.show().title(input(OTHER_TITLE)).is_none());
    assert!(engine.show().title(input(TITLE)).is_some());

    // Replacing a title resets it to the supplied field set.
    let mut restored = TitleFieldSet::from_template(&template()).unwrap();
    restored
        .update(0, &[(field(SCORE), FieldValue::Number(3))])
        .unwrap();
    show.set_title(input(TITLE), EngineTitle::new("Score", restored.clone()))
        .unwrap();
    assert_eq!(show.title(input(TITLE)).unwrap().fields, restored);
}

#[test]
fn title_commands_are_live_operations_and_never_enter_history() {
    for command in [save(0, Vec::new()), take(1, 0, Vec::new()), off_air(TITLE)] {
        assert_eq!(command.kind(), EngineCommandKind::LiveOperation);
    }

    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "lock",
        EngineCommand::SetEditLock {
            scope: EditLockScope::Project,
            locked: true,
        },
    ));
    assert_accepted(&run(
        &mut engine,
        "lock-title",
        EngineCommand::SetEditLock {
            scope: EditLockScope::Input(input(TITLE)),
            locked: true,
        },
    ));
    // Padlocks guard layout, not content: every title command still runs.
    assert_accepted(&run(
        &mut engine,
        "save",
        save(0, vec![(field(NAME), text("Ada"))]),
    ));
    assert_accepted(&run(&mut engine, "take", take(1, 1, Vec::new())));
    assert_accepted(&run(
        &mut engine,
        "update",
        update(1, vec![(field(SCORE), FieldValue::Number(1))]),
    ));
    assert_accepted(&run(&mut engine, "off", off_air(TITLE)));
    assert_eq!(engine.undo_entries().len(), 0);
    assert_eq!(engine.redo_entries().len(), 0);
    assert_eq!(revision(&engine), 2);
}

#[test]
fn saving_fields_advances_the_revision_once_and_reports_it() {
    let mut engine = engine();
    let outcome = run(
        &mut engine,
        "save",
        save(
            0,
            vec![
                (field(NAME), text("Grace Hopper")),
                (field(FILL), FieldValue::Color(Color::new(10, 20, 30, 255))),
            ],
        ),
    );
    assert_accepted(&outcome);
    assert_eq!(
        payloads(&outcome),
        vec![EngineEvent::TitleFieldsChanged {
            input: input(TITLE),
            revision: 1,
        }]
    );
    assert_eq!(revision(&engine), 1);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&text("Grace Hopper"))
    );
    assert_eq!(
        fields(&engine, TITLE).value(field(FILL)),
        Some(&FieldValue::Color(Color::new(10, 20, 30, 255)))
    );
    // The other title is untouched.
    assert_eq!(fields(&engine, OTHER_TITLE).revision(), 0);

    // An empty edit is accepted with one event but keeps the revision.
    let empty = run(&mut engine, "empty", save(1, Vec::new()));
    assert_accepted(&empty);
    assert_eq!(
        payloads(&empty),
        vec![EngineEvent::TitleFieldsChanged {
            input: input(TITLE),
            revision: 1,
        }]
    );
    assert_eq!(revision(&engine), 1);
    // Every accepted command keeps the counters in lockstep.
    assert_eq!(engine.revision().get(), engine.event_sequence().get());
    assert_eq!(engine.revision().get(), engine.runtime_generation().get());
}

#[test]
fn editors_of_different_fields_never_clobber_each_other() {
    // Two editors both saw revision 0 (GX-006, Protocol 2.96).
    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "studio",
        save(0, vec![(field(NAME), text("Ada"))]),
    ));
    assert_accepted(&run(
        &mut engine,
        "browser",
        save(0, vec![(field(SCORE), FieldValue::Number(7))]),
    ));
    assert_eq!(revision(&engine), 2);
    let title = fields(&engine, TITLE);
    assert_eq!(title.value(field(NAME)), Some(&text("Ada")));
    assert_eq!(title.value(field(SCORE)), Some(&FieldValue::Number(7)));
    assert_eq!(title.field_revision(field(NAME)), Some(1));
    assert_eq!(title.field_revision(field(SCORE)), Some(2));
    assert_eq!(title.field_revision(field(FILL)), Some(0));

    // The browser's stale edit of the name Studio changed is refused and
    // changes nothing; its message names the field.
    let before = engine.show().clone();
    let stale = run(
        &mut engine,
        "browser-name",
        save(0, vec![(field(NAME), text("Bea"))]),
    );
    assert_refused(
        &stale,
        TitleRejectionKind::RevisionConflict,
        RejectionCode::Conflict,
        "base_revision",
    );
    assert!(
        rejection(&stale)
            .message
            .contains(&format!("field {} changed at revision 1", field(NAME))),
        "{:?}",
        rejection(&stale)
    );
    assert_eq!(engine.show(), &before);
}

#[test]
fn field_refusals_carry_stable_codes_and_change_nothing() {
    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "seed",
        save(0, vec![(field(NAME), text("Ada"))]),
    ));
    let before = engine.show().clone();

    let cases = [
        (
            save(0, vec![(field(NAME), text("stale"))]),
            TitleRejectionKind::RevisionConflict,
            RejectionCode::Conflict,
            "base_revision",
        ),
        (
            save(1, vec![(field(77), text("x"))]),
            TitleRejectionKind::UnknownField,
            RejectionCode::InvalidCommand,
            "fields",
        ),
        (
            save(1, vec![(field(NAME), text("a")), (field(NAME), text("b"))]),
            TitleRejectionKind::DuplicateField,
            RejectionCode::InvalidCommand,
            "fields",
        ),
        (
            save(1, vec![(field(FILL), text("red"))]),
            TitleRejectionKind::FieldTypeMismatch,
            RejectionCode::InvalidCommand,
            "fields",
        ),
        (
            save(
                1,
                vec![(field(LOGO), FieldValue::Image(ImageSource::new("  ")))],
            ),
            TitleRejectionKind::InvalidFieldValue,
            RejectionCode::InvalidCommand,
            "fields",
        ),
        (
            save(
                1,
                vec![(field(NAME), text(&"x".repeat(MAX_TITLE_TEXT_CHARS + 1)))],
            ),
            TitleRejectionKind::ContentTooLarge,
            RejectionCode::InvalidCommand,
            "fields",
        ),
        (
            set_on(PLAIN, 0, TitleAirRequirement::OffAir, Vec::new()),
            TitleRejectionKind::UnknownTitle,
            RejectionCode::NotFound,
            "input",
        ),
        (
            set_on(99, 0, TitleAirRequirement::OffAir, Vec::new()),
            TitleRejectionKind::UnknownTitle,
            RejectionCode::NotFound,
            "input",
        ),
    ];
    for (index, (command, kind, code, field_name)) in cases.into_iter().enumerate() {
        let outcome = run(&mut engine, &format!("refused-{index}"), command);
        assert_refused(&outcome, kind, code, field_name);
        assert_eq!(outcome.events.len(), 0);
        assert_eq!(engine.show(), &before, "case {index} changed the show");
    }

    // The total content bound counts text and image-asset bytes together.
    let filler = "x".repeat(MAX_TITLE_TEXT_CHARS);
    assert_accepted(&run(
        &mut engine,
        "fill-name",
        save(1, vec![(field(NAME), text(&filler))]),
    ));
    // Replacing the logo frees its bytes; one byte over the bound is refused.
    let asset = format!(
        "asset://{}",
        "y".repeat(MAX_TITLE_CONTENT_BYTES - filler.len() + 1 - "asset://".len())
    );
    let too_large = run(
        &mut engine,
        "too-large",
        save(
            2,
            vec![(field(LOGO), FieldValue::Image(ImageSource::new(asset)))],
        ),
    );
    assert_refused(
        &too_large,
        TitleRejectionKind::ContentTooLarge,
        RejectionCode::InvalidCommand,
        "fields",
    );
    assert_eq!(revision(&engine), 2);
}

#[test]
fn an_exhausted_revision_is_refused() {
    let mut show = show();
    let values = template()
        .fields
        .iter()
        .map(|definition| (definition.id, definition.default.clone()))
        .collect::<Vec<_>>();
    show.set_title(
        input(TITLE),
        EngineTitle::new(
            "Lower third",
            TitleFieldSet::restore(&template(), u64::MAX, values).unwrap(),
        ),
    )
    .unwrap();
    let mut engine = engine_with(show);
    assert_refused(
        &run(
            &mut engine,
            "exhausted",
            save(u64::MAX, vec![(field(SCORE), FieldValue::Number(1))]),
        ),
        TitleRejectionKind::RevisionExhausted,
        RejectionCode::ResourceExhausted,
        "base_revision",
    );
    // An empty edit does not need a new revision.
    assert_accepted(&run(&mut engine, "empty", save(u64::MAX, Vec::new())));
}

#[test]
fn air_requirements_follow_overlays_and_program() {
    let mut engine = engine();
    // Off air: an on-air update is refused, a save is accepted.
    assert_refused(
        &run(
            &mut engine,
            "update-off",
            update(0, vec![(field(SCORE), FieldValue::Number(1))]),
        ),
        TitleRejectionKind::OffAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_accepted(&run(
        &mut engine,
        "save",
        save(0, vec![(field(SCORE), FieldValue::Number(1))]),
    ));

    // On an overlay: a save is refused, an update is accepted.
    assert_accepted(&run(
        &mut engine,
        "overlay",
        EngineCommand::TakeOverlay {
            channel: channel(2),
            source: input(TITLE),
        },
    ));
    assert_refused(
        &run(
            &mut engine,
            "save-on",
            save(1, vec![(field(SCORE), FieldValue::Number(2))]),
        ),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_accepted(&run(
        &mut engine,
        "update-on",
        update(1, vec![(field(SCORE), FieldValue::Number(2))]),
    ));
    assert_accepted(&run(
        &mut engine,
        "overlay-off",
        EngineCommand::OverlayOff {
            channel: channel(2),
        },
    ));

    // Preview is not on air.
    assert_accepted(&run(
        &mut engine,
        "preview",
        EngineCommand::SelectPreview(input(TITLE)),
    ));
    assert_accepted(&run(&mut engine, "save-preview", save(2, Vec::new())));

    // Program is on air.
    assert_accepted(&run(&mut engine, "cut", EngineCommand::Cut));
    assert_eq!(engine.show().desired_switcher().program(), input(TITLE));
    assert_refused(
        &run(&mut engine, "save-program", save(2, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_accepted(&run(
        &mut engine,
        "update-program",
        update(2, vec![(field(NAME), text("Live"))]),
    ));
    assert_eq!(revision(&engine), 3);
}

#[test]
fn a_save_is_refused_while_the_title_fades_out() {
    let mut engine = engine();
    fade_overlay(&mut engine, "fade", 1, 3);
    assert_accepted(&execute(&mut engine, "take", take(1, 0, Vec::new())));
    ticks(&mut engine, 4);
    assert!(realized_shows(&engine, 1));

    assert_accepted(&execute(&mut engine, "off", off_air(TITLE)));
    // Desired is off at once; the realized switcher has not even started.
    assert!(!desired_shows(&engine, 1));
    assert!(realized_shows(&engine, 1));
    assert_refused(
        &execute(&mut engine, "save-pending", save(0, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    engine.tick().unwrap();
    assert!(
        engine
            .realized_switcher()
            .overlay(channel(1))
            .is_transitioning()
    );
    assert_refused(
        &execute(&mut engine, "save-fading", save(0, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    // While fading out, the title is still on air for live updates.
    assert_accepted(&execute(
        &mut engine,
        "update-fading",
        update(0, vec![(field(NAME), text("Bye"))]),
    ));
    ticks(&mut engine, 4);
    assert!(
        !engine
            .realized_switcher()
            .overlay(channel(1))
            .is_transitioning()
    );
    assert!(!realized_shows(&engine, 1));
    assert_accepted(&run(&mut engine, "save-after", save(1, Vec::new())));
}

#[test]
fn take_applies_fields_before_the_overlay_realizes() {
    let mut engine = engine();
    let outcome = execute(
        &mut engine,
        "take",
        take(
            2,
            0,
            vec![
                (field(NAME), text("Katherine Johnson")),
                (field(FILL), FieldValue::Color(Color::new(0, 80, 160, 255))),
            ],
        ),
    );
    assert_accepted(&outcome);
    assert_eq!(
        payloads(&outcome),
        vec![EngineEvent::DesiredSwitcherChanged(take(
            2,
            0,
            vec![
                (field(NAME), text("Katherine Johnson")),
                (field(FILL), FieldValue::Color(Color::new(0, 80, 160, 255))),
            ],
        ))]
    );
    // At acceptance the fields are current and desired shows the title, but
    // nothing has reached the realized switcher yet.
    assert_eq!(revision(&engine), 1);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&text("Katherine Johnson"))
    );
    assert!(desired_shows(&engine, 2));
    assert!(!realized_shows(&engine, 2));

    let frame = engine.tick().unwrap();
    assert!(realized_shows(&engine, 2));
    assert_eq!(
        frame.overlays[channel(2).index()].source(),
        Some(input(TITLE))
    );
    assert_eq!(revision(&engine), 1);
    assert_eq!(engine.revision().get(), engine.runtime_generation().get());
}

#[test]
fn a_title_data_row_maps_strings_by_field_name_and_keeps_live_on_request() {
    let mut engine = engine();
    let row =
        |pairs: &[(&str, &str)], keep_live: bool, base_revision: u64| EngineCommand::SetTitleRow {
            input: input(TITLE),
            base_revision,
            require: TitleAirRequirement::OffAir,
            values: pairs
                .iter()
                .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
                .collect(),
            keep_live,
        };
    let saved = run(
        &mut engine,
        "row",
        row(
            &[
                ("field-1", "hello"),
                ("field-2", "#112233"),
                ("field-4", "42"),
            ],
            false,
            0,
        ),
    );
    assert_accepted(&saved);
    let set = fields(&engine, TITLE);
    assert_eq!(
        set.value(field(NAME)),
        Some(&FieldValue::Text("hello".into()))
    );
    assert_eq!(
        set.value(field(FILL)),
        Some(&FieldValue::Color(Color::new(0x11, 0x22, 0x33, 0xff)))
    );
    assert_eq!(set.value(field(SCORE)), Some(&FieldValue::Number(42)));

    // A failed number is omitted with keep_live while the mapped text saves.
    let kept = run(
        &mut engine,
        "row-keep",
        row(&[("field-1", "live"), ("field-4", "not a number")], true, 1),
    );
    assert_accepted(&kept);
    let set = fields(&engine, TITLE);
    assert_eq!(
        set.value(field(NAME)),
        Some(&FieldValue::Text("live".into()))
    );
    assert_eq!(set.value(field(SCORE)), Some(&FieldValue::Number(42)));

    // Without keep_live the whole row is refused and nothing changes.
    let refused = run(
        &mut engine,
        "row-refused",
        row(&[("field-1", "lost"), ("field-4", "nope")], false, 2),
    );
    assert_eq!(rejection(&refused).code, RejectionCode::InvalidCommand);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text("live".into()))
    );

    // A row naming a field the template does not define is refused.
    let unknown = run(&mut engine, "row-unknown", row(&[("nope", "1")], true, 2));
    assert_eq!(rejection(&unknown).code, RejectionCode::NotFound);
}

#[test]
#[allow(clippy::too_many_lines)] // one complete preview lifecycle
fn a_title_preview_stages_inspects_commits_and_discards_atomically() {
    let mut engine = engine();
    let preview = |operation: EngineTitlePreviewOperation| EngineCommand::SetTitlePreview {
        input: input(TITLE),
        operation,
    };
    let stage = |pairs: &[(&str, &str)], policy: EngineTitlePreviewPolicy| {
        preview(EngineTitlePreviewOperation::Stage {
            policy,
            values: pairs
                .iter()
                .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
                .collect(),
        })
    };
    let commit = |base_revision: u64, require: TitleAirRequirement| {
        preview(EngineTitlePreviewOperation::Commit {
            base_revision,
            require,
        })
    };

    assert_accepted(&run(
        &mut engine,
        "preview-stage",
        stage(
            &[
                ("field-1", "staged"),
                ("field-2", "#112233"),
                ("field-4", "7"),
            ],
            EngineTitlePreviewPolicy::RequireComplete,
        ),
    ));
    {
        let title = engine.show().title(input(TITLE)).unwrap();
        assert_eq!(
            title.fields.value(field(NAME)),
            Some(&FieldValue::Text(String::new()))
        );
        let staged = title.preview.staged().expect("a preview is staged");
        assert_eq!(staged.changes.len(), 3);
        assert_eq!(staged.next.len(), 3);
    }

    let off_air = run(
        &mut engine,
        "preview-commit-onaire",
        commit(0, TitleAirRequirement::OnAir),
    );
    assert_eq!(rejection(&off_air).code, RejectionCode::Conflict);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text(String::new()))
    );
    assert!(
        engine
            .show()
            .title(input(TITLE))
            .unwrap()
            .preview
            .staged()
            .is_some(),
        "an air-refused commit keeps the stage"
    );

    let stale_commit = run(
        &mut engine,
        "preview-commit-stale",
        commit(1, TitleAirRequirement::OffAir),
    );
    assert_eq!(rejection(&stale_commit).code, RejectionCode::Conflict);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text(String::new()))
    );
    assert!(
        engine
            .show()
            .title(input(TITLE))
            .unwrap()
            .preview
            .staged()
            .is_some(),
        "a refused commit keeps the stage"
    );

    assert_accepted(&run(
        &mut engine,
        "preview-commit",
        commit(0, TitleAirRequirement::OffAir),
    ));
    let set = fields(&engine, TITLE);
    assert_eq!(
        set.value(field(NAME)),
        Some(&FieldValue::Text("staged".into()))
    );
    assert_eq!(
        set.value(field(FILL)),
        Some(&FieldValue::Color(Color::new(0x11, 0x22, 0x33, 0xff)))
    );
    assert_eq!(set.value(field(SCORE)), Some(&FieldValue::Number(7)));
    {
        let preview = &engine.show().title(input(TITLE)).unwrap().preview;
        assert_eq!(preview.revision(), 1);
        assert!(preview.staged().is_none());
        assert_eq!(preview.live().len(), 3);
    }

    // Incomplete staging is refused under require_complete and keeps live.
    let incomplete = run(
        &mut engine,
        "preview-incomplete",
        stage(
            &[("field-1", "lost"), ("field-4", "not a number")],
            EngineTitlePreviewPolicy::RequireComplete,
        ),
    );
    assert_eq!(rejection(&incomplete).code, RejectionCode::InvalidCommand);
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text("staged".into()))
    );

    // keep_live_on_error keeps the live preview value of the failed field.
    assert_accepted(&run(
        &mut engine,
        "preview-keep",
        stage(
            &[("field-1", "live"), ("field-4", "not a number")],
            EngineTitlePreviewPolicy::KeepLiveOnError,
        ),
    ));
    let staged = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .preview
        .staged()
        .unwrap();
    assert_eq!(
        staged.next.get("field-1"),
        Some(&fm_data::BoundValue::Text("live".into()))
    );
    assert_eq!(
        staged.next.get("field-4"),
        Some(&fm_data::BoundValue::Number(7))
    );
    assert_eq!(staged.changes.len(), 2);
    assert!(staged.changes.iter().any(
        |change| matches!(change, fm_data::FieldChange::Changed { field, .. } if field == "field-1")
    ));
    assert!(staged.changes.iter().any(
        |change| matches!(change, fm_data::FieldChange::Removed { field, .. } if field == "field-2")
    ));
    assert_accepted(&run(
        &mut engine,
        "preview-commit-keep",
        commit(1, TitleAirRequirement::OffAir),
    ));
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text("live".into()))
    );
    assert_eq!(
        fields(&engine, TITLE).value(field(SCORE)),
        Some(&FieldValue::Number(7))
    );
    assert_eq!(
        engine
            .show()
            .title(input(TITLE))
            .unwrap()
            .preview
            .revision(),
        2
    );

    // Discard drops a stage without changing live values; unknown fields,
    // empty rows, and absent stages are refused or harmless as documented.
    assert_accepted(&run(
        &mut engine,
        "preview-restage",
        stage(
            &[("field-1", "discard me")],
            EngineTitlePreviewPolicy::RequireComplete,
        ),
    ));
    assert_accepted(&run(
        &mut engine,
        "preview-discard",
        preview(EngineTitlePreviewOperation::Discard),
    ));
    assert!(
        engine
            .show()
            .title(input(TITLE))
            .unwrap()
            .preview
            .staged()
            .is_none()
    );
    assert_eq!(
        fields(&engine, TITLE).value(field(NAME)),
        Some(&FieldValue::Text("live".into()))
    );
    let empty = run(
        &mut engine,
        "preview-empty",
        stage(&[], EngineTitlePreviewPolicy::KeepLiveOnError),
    );
    assert_eq!(rejection(&empty).code, RejectionCode::InvalidCommand);
    let unknown = run(
        &mut engine,
        "preview-unknown",
        stage(&[("nope", "1")], EngineTitlePreviewPolicy::KeepLiveOnError),
    );
    assert_eq!(rejection(&unknown).code, RejectionCode::NotFound);
    let nothing = run(
        &mut engine,
        "preview-nothing",
        commit(2, TitleAirRequirement::OffAir),
    );
    assert_eq!(rejection(&nothing).code, RejectionCode::Conflict);
}

#[test]
#[allow(clippy::too_many_lines)] // one complete scoreboard lifecycle
fn a_title_scoreboard_initializes_operates_and_reports_errors() {
    let mut engine = engine();
    let init = |input_id: InputId, preset: EngineScoreboardPreset| EngineCommand::Scoreboard {
        input: input_id,
        operation: EngineScoreboardOperation::Init {
            preset,
            home_name: "Harbor City".into(),
            home_abbreviation: "HAR".into(),
            away_name: "Valley United".into(),
            away_abbreviation: "VAL".into(),
        },
    };
    let act = |expected_revision: u64, entries: &[(&str, &str)]| EngineCommand::Scoreboard {
        input: input(TITLE),
        operation: EngineScoreboardOperation::Action {
            expected_revision,
            entries: entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        },
    };

    assert_accepted(&run(
        &mut engine,
        "score-init",
        init(input(TITLE), EngineScoreboardPreset::Basketball),
    ));
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .expect("the scoreboard exists");
    assert_eq!(board.team(fm_titles::TeamSide::Home).name, "Harbor City");
    assert_eq!(board.revision(), 0);
    assert_eq!(board.period(), 1);
    assert!(board.shot_clock().is_some());
    assert!(!board.clock().is_running());

    let missing = run(
        &mut engine,
        "score-missing",
        EngineCommand::Scoreboard {
            input: input(OTHER_TITLE),
            operation: EngineScoreboardOperation::Action {
                expected_revision: 0,
                entries: vec![("home.score".into(), "1".into())],
            },
        },
    );
    assert_eq!(rejection(&missing).code, RejectionCode::NotFound);

    let applied = run(
        &mut engine,
        "score-action",
        act(
            0,
            &[
                ("home.score", "3"),
                ("away.score", "12"),
                ("home.player", "23 Jane Doe"),
                ("home.roster.add", "23 Jane Doe"),
                ("period", "2"),
                ("clock.ms", "90000"),
                ("clock.running", "true"),
            ],
        ),
    );
    assert_accepted(&applied);
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .unwrap();
    assert_eq!(board.revision(), 1);
    assert_eq!(board.team(fm_titles::TeamSide::Home).score, 3);
    assert_eq!(board.team(fm_titles::TeamSide::Away).score, 12);
    assert_eq!(
        board
            .team(fm_titles::TeamSide::Home)
            .player
            .as_ref()
            .map(fm_titles::Player::display)
            .as_deref(),
        Some("23 Jane Doe")
    );
    assert_eq!(board.period(), 2);
    assert!(board.clock().is_running());
    assert_eq!(board.clock().display(board.last_frame()), "01:30");
    assert_eq!(
        board
            .team(fm_titles::TeamSide::Home)
            .roster
            .iter()
            .map(fm_titles::Player::display)
            .collect::<Vec<_>>(),
        ["23 Jane Doe"]
    );

    // Stale revisions and out-of-range or unknown actions leave state alone.
    let stale = run(&mut engine, "score-stale", act(0, &[("home.score", "9")]));
    assert_eq!(rejection(&stale).code, RejectionCode::Conflict);
    let unknown = run(&mut engine, "score-unknown", act(1, &[("home.nope", "1")]));
    assert_eq!(rejection(&unknown).code, RejectionCode::InvalidCommand);
    let too_high = run(&mut engine, "score-high", act(1, &[("home.score", "999")]));
    assert_eq!(rejection(&too_high).code, RejectionCode::InvalidCommand);
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .unwrap();
    assert_eq!(board.revision(), 1);
    assert_eq!(board.team(fm_titles::TeamSide::Home).score, 3);

    // Soccer has no shot clock; the action is refused without changing state.
    assert_accepted(&run(
        &mut engine,
        "score-soccer",
        init(input(TITLE), EngineScoreboardPreset::Soccer),
    ));
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .unwrap();
    assert!(board.shot_clock().is_none());
    assert_eq!(
        board.clock().config().direction,
        fm_titles::ClockDirection::CountUp
    );
    let no_shot = run(
        &mut engine,
        "score-no-shot",
        act(0, &[("shot_clock.running", "true")]),
    );
    assert_eq!(rejection(&no_shot).code, RejectionCode::InvalidCommand);
}

#[test]
#[allow(clippy::too_many_lines)] // one template binding and publish lifecycle
fn a_title_scoreboard_publishes_canonical_fields_atomically() {
    let definition = |id: u128, name: &str, default: FieldValue| FieldDefinition {
        id: field(id),
        name: name.into(),
        default,
        exposed: true,
    };
    let template = TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(11).unwrap()),
        name: "Scoreboard".into(),
        width: 64,
        height: 16,
        background: Color::TRANSPARENT,
        fields: vec![
            definition(1, "Home Name", FieldValue::Text(String::new())),
            definition(2, "home_score", FieldValue::Number(0)),
            definition(3, "clock", FieldValue::Text(String::new())),
            definition(4, "period", FieldValue::Number(1)),
            definition(5, "away_player", FieldValue::Text(String::new())),
            definition(6, "shot_clock", FieldValue::Text(String::new())),
            // A wrong-typed field is ignored rather than breaking updates.
            definition(7, "home_player", FieldValue::Color(Color::BLACK)),
        ],
        elements: Vec::new(),
        animation: fm_titles::TitleAnimation::default(),
    };
    let mut show = show();
    show.set_title(
        input(TITLE),
        EngineTitle::new(
            "Scoreboard",
            TitleFieldSet::from_template(&template).unwrap(),
        ),
    )
    .unwrap();
    let mut engine = engine_with(show);
    let init = EngineCommand::Scoreboard {
        input: input(TITLE),
        operation: EngineScoreboardOperation::Init {
            preset: EngineScoreboardPreset::Basketball,
            home_name: "Harbor City".into(),
            home_abbreviation: "HAR".into(),
            away_name: "Valley United".into(),
            away_abbreviation: "VAL".into(),
        },
    };
    assert_accepted(&run(&mut engine, "score-init", init));
    let published = fields(&engine, TITLE);
    assert_eq!(published.revision(), 1);
    assert_eq!(
        published.value(field(1)),
        Some(&FieldValue::Text("Harbor City".into()))
    );
    assert_eq!(published.value(field(2)), Some(&FieldValue::Number(0)));
    assert_eq!(
        published.value(field(3)),
        Some(&FieldValue::Text("10:00".into()))
    );
    assert_eq!(published.value(field(4)), Some(&FieldValue::Number(1)));
    assert_eq!(
        published.value(field(6)),
        Some(&FieldValue::Text("00:24".into()))
    );
    // The wrong-typed home_player field was not bound or overwritten.
    assert_eq!(
        published.value(field(7)),
        Some(&FieldValue::Color(Color::BLACK))
    );

    let action = EngineCommand::Scoreboard {
        input: input(TITLE),
        operation: EngineScoreboardOperation::Action {
            expected_revision: 0,
            entries: [
                ("home.score", "3"),
                ("home.player", "23 Jane Doe"),
                ("period", "2"),
                ("clock.ms", "90000"),
                ("clock.running", "true"),
                ("away.player", "7 Ana"),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect(),
        },
    };
    assert_accepted(&run(&mut engine, "score-action", action));
    let published = fields(&engine, TITLE);
    assert_eq!(published.revision(), 2);
    assert_eq!(published.value(field(2)), Some(&FieldValue::Number(3)));
    assert_eq!(published.value(field(4)), Some(&FieldValue::Number(2)));
    assert_eq!(
        published.value(field(5)),
        Some(&FieldValue::Text("7 Ana".into()))
    );
    // home_player is wrong-typed, so it remains unbound.
    assert_eq!(
        published.value(field(7)),
        Some(&FieldValue::Color(Color::BLACK))
    );
    assert_eq!(
        published.value(field(3)),
        Some(&FieldValue::Text("01:30".into()))
    );

    // A board-only action changes no bound field and leaves the field
    // revision untouched.
    let quiet = EngineCommand::Scoreboard {
        input: input(TITLE),
        operation: EngineScoreboardOperation::Action {
            expected_revision: 1,
            entries: vec![("shot_clock.running".into(), "false".into())],
        },
    };
    assert_accepted(&run(&mut engine, "score-quiet", quiet));
    let published = fields(&engine, TITLE);
    assert_eq!(published.revision(), 2);
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .unwrap();
    assert_eq!(board.revision(), 2);
}

#[test]
fn a_title_crawl_restores_and_replaces_item_texts_preserving_style() {
    let config = fm_titles::CrawlConfig {
        mode: fm_titles::CrawlMode::Crawl,
        bounds: Bounds {
            x: 0,
            y: 0,
            width: 320,
            height: 40,
        },
        speed: fm_titles::CrawlSpeed::new(60, 1).unwrap(),
        frame_rate: FrameRate::new(25, 1).unwrap(),
        start_frame: 0,
        separator: " | ".into(),
        gap_px: 16,
        font: fm_titles::FontStyle {
            family: "Sans".into(),
            size_px: 20,
        },
        fill: Color::new(255, 255, 255, 255),
        background: None,
        opacity: 255,
        alignment: fm_titles::Alignment::default(),
    };
    let snapshot = fm_titles::CrawlSnapshot {
        config,
        items: vec![
            fm_titles::CrawlItemSnapshot {
                text: "one".into(),
                fill: Some(Color::new(255, 0, 0, 255)),
                logo: None,
            },
            fm_titles::CrawlItemSnapshot {
                text: "two".into(),
                fill: None,
                logo: Some(fm_titles::CrawlLogoSnapshot {
                    asset: "asset://logos/two.png".into(),
                    width_px: 24,
                }),
            },
        ],
    };
    let mut show = show();
    show.set_title(input(TITLE), title().with_crawl(Some(snapshot)))
        .unwrap();
    let mut engine = engine_with(show);
    let outcome = execute(
        &mut engine,
        "crawl-texts",
        EngineCommand::Crawl {
            input: input(TITLE),
            operation: EngineCrawlOperation::SetTexts {
                texts: vec!["First headline".into(), "Second headline".into()],
            },
        },
    );
    assert_accepted(&outcome);
    let crawl = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .crawl
        .as_ref()
        .unwrap();
    assert_eq!(crawl.items.len(), 2);
    assert_eq!(crawl.items[0].text, "First headline");
    assert_eq!(crawl.items[0].fill, Some(Color::new(255, 0, 0, 255)));
    assert_eq!(crawl.items[1].text, "Second headline");
    assert_eq!(
        crawl.items[1].logo.as_ref().map(|logo| logo.asset.as_str()),
        Some("asset://logos/two.png")
    );
    let missing = execute(
        &mut engine,
        "crawl-missing",
        EngineCommand::Crawl {
            input: input(OTHER_TITLE),
            operation: EngineCrawlOperation::SetTexts {
                texts: vec!["x".into()],
            },
        },
    );
    assert_eq!(rejection(&missing).code, RejectionCode::NotFound);
}

#[test]
#[allow(clippy::too_many_lines)] // one tick-driven countdown and expiry lifecycle
fn scoreboard_ticks_refresh_countdown_fields_and_report_expiry() {
    let definition = |id: u128, name: &str, default: FieldValue| FieldDefinition {
        id: field(id),
        name: name.into(),
        default,
        exposed: true,
    };
    let template = TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(12).unwrap()),
        name: "Scoreboard ticks".into(),
        width: 64,
        height: 16,
        background: Color::TRANSPARENT,
        fields: vec![
            definition(1, "home_score", FieldValue::Number(0)),
            definition(2, "clock", FieldValue::Text(String::new())),
            definition(3, "shot_clock", FieldValue::Text(String::new())),
            definition(4, "period", FieldValue::Number(1)),
        ],
        elements: Vec::new(),
        animation: fm_titles::TitleAnimation::default(),
    };
    let mut show = show();
    show.set_title(
        input(TITLE),
        EngineTitle::new(
            "Scoreboard ticks",
            TitleFieldSet::from_template(&template).unwrap(),
        ),
    )
    .unwrap();
    let mut engine = engine_with(show);
    assert_accepted(&run(
        &mut engine,
        "tick-init",
        EngineCommand::Scoreboard {
            input: input(TITLE),
            operation: EngineScoreboardOperation::Init {
                preset: EngineScoreboardPreset::Basketball,
                home_name: "Harbor".into(),
                home_abbreviation: "HAR".into(),
                away_name: "Valley".into(),
                away_abbreviation: "VAL".into(),
            },
        },
    ));
    assert_accepted(&run(
        &mut engine,
        "tick-start",
        EngineCommand::Scoreboard {
            input: input(TITLE),
            operation: EngineScoreboardOperation::Action {
                expected_revision: 0,
                entries: [
                    ("clock.ms", "2000"),
                    ("clock.running", "true"),
                    ("shot_clock.ms", "1000"),
                    ("shot_clock.running", "true"),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
            },
        },
    ));
    let published = fields(&engine, TITLE);
    assert_eq!(
        published.value(field(2)),
        Some(&FieldValue::Text("00:02".into()))
    );
    assert_eq!(
        published.value(field(3)),
        Some(&FieldValue::Text("00:01".into()))
    );
    let initial_revision = published.revision();

    let mut expiries: Vec<EngineScoreboardExpiry> = Vec::new();
    let mut update_frames = Vec::new();
    for _ in 0..60 {
        let frame = engine.tick().unwrap();
        if !frame.scoreboard_field_updates.is_empty() {
            assert_eq!(frame.scoreboard_field_updates, vec![input(TITLE)]);
            update_frames.push(frame.frame.get());
        }
        expiries.extend(frame.scoreboard_expiries);
    }
    assert_eq!(update_frames, vec![26, 51]);
    assert_eq!(
        expiries,
        vec![
            EngineScoreboardExpiry {
                input: input(TITLE),
                clock: EngineScoreboardClock::Shot,
                frame: 26,
            },
            EngineScoreboardExpiry {
                input: input(TITLE),
                clock: EngineScoreboardClock::Game,
                frame: 51,
            },
        ]
    );
    let published = fields(&engine, TITLE);
    assert_eq!(
        published.value(field(2)),
        Some(&FieldValue::Text("00:00".into()))
    );
    assert_eq!(
        published.value(field(3)),
        Some(&FieldValue::Text("00:00".into()))
    );
    assert!(published.revision() > initial_revision);
    let board = engine
        .show()
        .title(input(TITLE))
        .unwrap()
        .scoreboard
        .as_ref()
        .unwrap();
    assert!(!board.clock().is_running());
    assert!(!board.shot_clock().unwrap().is_running());
    assert_eq!(board.clock().expired_at(), Some(51));
    assert_eq!(board.shot_clock().unwrap().expired_at(), Some(26));
}

#[test]
fn take_refuses_an_on_air_title_and_stale_fields_atomically() {
    let mut engine = engine();
    // A stale take neither changes fields nor puts the title on air.
    let stale = run(
        &mut engine,
        "stale",
        take(1, 5, vec![(field(NAME), text("x"))]),
    );
    assert_refused(
        &stale,
        TitleRejectionKind::RevisionConflict,
        RejectionCode::Conflict,
        "base_revision",
    );
    assert!(!desired_shows(&engine, 1));
    assert!(!realized_shows(&engine, 1));
    assert_eq!(revision(&engine), 0);

    let not_a_title = run(
        &mut engine,
        "plain",
        EngineCommand::TakeTitle {
            input: input(PLAIN),
            channel: channel(1),
            base_revision: 0,
            fields: Vec::new(),
        },
    );
    assert_refused(
        &not_a_title,
        TitleRejectionKind::UnknownTitle,
        RejectionCode::NotFound,
        "input",
    );

    assert_accepted(&run(
        &mut engine,
        "take",
        take(1, 0, vec![(field(NAME), text("On"))]),
    ));
    let again = run(
        &mut engine,
        "again",
        take(3, 1, vec![(field(NAME), text("Twice"))]),
    );
    assert_refused(
        &again,
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert!(!desired_shows(&engine, 3));
    assert_eq!(revision(&engine), 1);

    // A title on Program is on air too.
    let mut program = engine_with(show());
    assert_accepted(&run(
        &mut program,
        "preview",
        EngineCommand::SelectPreview(input(TITLE)),
    ));
    assert_accepted(&run(&mut program, "cut", EngineCommand::Cut));
    assert_refused(
        &run(&mut program, "take", take(1, 0, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
}

#[test]
fn take_is_refused_while_a_fade_out_is_still_realizing() {
    let mut engine = engine();
    fade_overlay(&mut engine, "fade", 1, 3);
    assert_accepted(&run(&mut engine, "take", take(1, 0, Vec::new())));
    ticks(&mut engine, 3);
    assert_accepted(&run(&mut engine, "off", off_air(TITLE)));
    assert!(
        engine
            .realized_switcher()
            .overlay(channel(1))
            .is_transitioning()
    );
    assert_refused(
        &execute(&mut engine, "retake", take(2, 0, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    ticks(&mut engine, 3);
    assert_accepted(&run(&mut engine, "retake-after", take(2, 0, Vec::new())));
    assert!(realized_shows(&engine, 2));
}

#[test]
fn off_air_clears_the_single_showing_channel() {
    let mut engine = engine();
    assert_refused(
        &run(&mut engine, "not-on", off_air(TITLE)),
        TitleRejectionKind::OffAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_refused(
        &run(&mut engine, "plain", off_air(PLAIN)),
        TitleRejectionKind::UnknownTitle,
        RejectionCode::NotFound,
        "input",
    );

    assert_accepted(&run(&mut engine, "take", take(3, 0, Vec::new())));
    // Another title on another channel is unaffected.
    assert_accepted(&run(
        &mut engine,
        "other",
        EngineCommand::TakeTitle {
            input: input(OTHER_TITLE),
            channel: channel(1),
            base_revision: 0,
            fields: Vec::new(),
        },
    ));
    let outcome = execute(&mut engine, "off", off_air(TITLE));
    assert_accepted(&outcome);
    assert_eq!(
        payloads(&outcome),
        vec![EngineEvent::DesiredSwitcherChanged(off_air(TITLE))]
    );
    assert!(!desired_shows(&engine, 3));
    assert!(realized_shows(&engine, 3));
    engine.tick().unwrap();
    assert!(!realized_shows(&engine, 3));
    let other = engine.realized_switcher().overlay(channel(1));
    assert!(other.is_active());
    assert_eq!(other.source(), Some(input(OTHER_TITLE)));

    // Already off: a second off-air is refused.
    assert_refused(
        &run(&mut engine, "off-again", off_air(TITLE)),
        TitleRejectionKind::OffAir,
        RejectionCode::Conflict,
        "input",
    );
}

#[test]
fn off_air_refuses_program_and_multiple_channels() {
    let mut engine = engine();
    for (key, on) in [("one", 1), ("two", 2)] {
        assert_accepted(&run(
            &mut engine,
            key,
            EngineCommand::TakeOverlay {
                channel: channel(on),
                source: input(TITLE),
            },
        ));
    }
    assert_refused(
        &run(&mut engine, "off-multiple", off_air(TITLE)),
        TitleRejectionKind::OnMultipleOverlays,
        RejectionCode::Conflict,
        "input",
    );
    assert!(desired_shows(&engine, 1) && desired_shows(&engine, 2));

    let mut program = engine_with(show());
    assert_accepted(&run(
        &mut program,
        "preview",
        EngineCommand::SelectPreview(input(TITLE)),
    ));
    assert_accepted(&run(&mut program, "cut", EngineCommand::Cut));
    assert_refused(
        &run(&mut program, "off-program", off_air(TITLE)),
        TitleRejectionKind::OnProgram,
        RejectionCode::Conflict,
        "input",
    );
    // Program wins even when an overlay also shows the title.
    assert_accepted(&run(
        &mut program,
        "overlay",
        EngineCommand::TakeOverlay {
            channel: channel(1),
            source: input(TITLE),
        },
    ));
    assert_refused(
        &run(&mut program, "off-both", off_air(TITLE)),
        TitleRejectionKind::OnProgram,
        RejectionCode::Conflict,
        "input",
    );
}

#[test]
fn title_commands_run_during_a_program_transition() {
    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "fade",
        EngineCommand::Fade {
            duration_frames: 10,
        },
    ));
    // Ordinary switching is refused while the transition is in flight...
    let busy = run(
        &mut engine,
        "busy",
        EngineCommand::SelectPreview(input(PLAIN)),
    );
    assert_eq!(rejection(&busy).code, RejectionCode::Conflict);
    // ...but title content and title overlays are not.
    assert_accepted(&run(
        &mut engine,
        "save",
        save(0, vec![(field(NAME), text("Mid"))]),
    ));
    assert_accepted(&run(&mut engine, "take", take(1, 1, Vec::new())));
    assert_accepted(&run(
        &mut engine,
        "update",
        update(1, vec![(field(SCORE), FieldValue::Number(9))]),
    ));
    assert_accepted(&run(&mut engine, "off", off_air(TITLE)));
    // The transition endpoints themselves are on air: Program (1) fades to
    // Preview (2), neither of which is a title, so nothing else changed.
    ticks(&mut engine, 10);
    assert_eq!(engine.realized_switcher().program(), input(PREVIEW));
    assert_eq!(revision(&engine), 2);
}

#[test]
fn a_title_in_a_transition_is_on_air() {
    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "preview",
        EngineCommand::SelectPreview(input(TITLE)),
    ));
    assert_accepted(&run(
        &mut engine,
        "fade",
        EngineCommand::Fade { duration_frames: 5 },
    ));
    assert!(engine.realized_switcher().transition().is_some());
    assert_refused(
        &run(&mut engine, "save", save(0, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_refused(
        &run(&mut engine, "off", off_air(TITLE)),
        TitleRejectionKind::OnProgram,
        RejectionCode::Conflict,
        "input",
    );
}

#[test]
fn a_title_playing_as_stinger_media_is_on_air() {
    let mut engine = engine();
    let slot = fm_switcher::StingerSlotId::new(1).unwrap();
    assert_accepted(&run(
        &mut engine,
        "stinger",
        EngineCommand::ConfigureStinger {
            slot,
            descriptor: fm_switcher::StingerDescriptor {
                media_input: input(TITLE),
                preload: true,
                cut_point_frames: 2,
                audio_policy: fm_switcher::StingerAudioPolicy::Muted,
                missing_media_fallback: fm_switcher::MissingMediaFallback::Cut,
            },
        },
    ));
    // A configured but idle Stinger does not put its media on air.
    assert_accepted(&run(
        &mut engine,
        "idle-save",
        save(0, vec![(field(NAME), text("Idle"))]),
    ));
    assert_accepted(&run(
        &mut engine,
        "play",
        EngineCommand::Stinger {
            slot,
            duration_frames: 5,
        },
    ));
    assert!(engine.realized_switcher().transition().is_some());
    assert_refused(
        &run(&mut engine, "save", save(1, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_refused(
        &run(&mut engine, "take", take(1, 1, Vec::new())),
        TitleRejectionKind::OnAir,
        RejectionCode::Conflict,
        "input",
    );
    assert_accepted(&run(
        &mut engine,
        "live",
        update(1, vec![(field(NAME), text("Playing"))]),
    ));
    ticks(&mut engine, 5);
    assert!(engine.realized_switcher().transition().is_none());
    assert_accepted(&run(&mut engine, "after", save(2, Vec::new())));
}

#[test]
fn replaying_a_title_command_returns_the_same_receipt() {
    let mut engine = engine();
    let command = save(0, vec![(field(NAME), text("Once"))]);
    let first = run(&mut engine, "save", command.clone());
    assert_accepted(&first);
    let replay = run(&mut engine, "save", command);
    assert!(replay.replayed);
    assert_eq!(replay.receipt, first.receipt);
    assert_eq!(replay.events.len(), 0);
    assert_eq!(revision(&engine), 1);

    let refused = run(&mut engine, "stale", save(0, Vec::new()));
    let refused_replay = run(&mut engine, "stale", save(0, Vec::new()));
    assert!(refused_replay.replayed);
    assert_eq!(refused_replay.receipt, refused.receipt);

    let take_first = run(&mut engine, "take", take(1, 1, Vec::new()));
    let take_replay = run(&mut engine, "take", take(1, 1, Vec::new()));
    assert!(take_replay.replayed);
    assert_eq!(take_replay.receipt, take_first.receipt);
    assert!(realized_shows(&engine, 1));
}

#[test]
fn snapshots_round_trip_title_revisions_and_values() {
    let mut engine = engine();
    assert_accepted(&run(
        &mut engine,
        "save",
        save(
            0,
            vec![
                (field(NAME), text("Snapshot")),
                (
                    field(LOGO),
                    FieldValue::Image(ImageSource::new("asset://other.png")),
                ),
            ],
        ),
    ));
    assert_accepted(&run(
        &mut engine,
        "take",
        take(2, 1, vec![(field(SCORE), FieldValue::Number(42))]),
    ));
    let snapshot = engine.snapshot().unwrap();
    assert_eq!(
        snapshot
            .show()
            .title(input(TITLE))
            .unwrap()
            .fields
            .revision(),
        2
    );

    let mut restored = Engine::restore(snapshot.clone()).unwrap();
    assert_eq!(restored.show(), engine.show());
    assert_eq!(revision(&restored), 2);
    assert_eq!(
        fields(&restored, TITLE).value(field(SCORE)),
        Some(&FieldValue::Number(42))
    );
    assert_eq!(fields(&restored, OTHER_TITLE), fields(&engine, OTHER_TITLE));
    assert_eq!(restored.snapshot().unwrap(), snapshot);

    // The restored title keeps its per-field revisions for compare-and-set:
    // the score changed at revision 2, so an edit of it based on 1 is stale.
    assert_refused(
        &run(
            &mut restored,
            "stale",
            update(1, vec![(field(SCORE), FieldValue::Number(43))]),
        ),
        TitleRejectionKind::RevisionConflict,
        RejectionCode::Conflict,
        "base_revision",
    );
    assert_accepted(&run(
        &mut restored,
        "live",
        update(2, vec![(field(NAME), text("Restored"))]),
    ));
    assert_eq!(revision(&restored), 3);
    // Replays of keys retained across the snapshot keep their receipts.
    let replay = run(&mut restored, "save", save(0, Vec::new()));
    assert!(replay.replayed);
    assert!(replay.receipt.accepted().is_some());
}
