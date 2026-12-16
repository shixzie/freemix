//! Remote scoreboard authoring and control (GX-003, Protocol 2.181).

use std::net::SocketAddr;

use fm_protocol::{
    ScoreboardClockStatus, ScoreboardEntry, ScoreboardOperation, ScoreboardPreset,
    ScoreboardStateResponse,
};

use crate::app::{AppFailure, AppResult, input_id};
use crate::remote;

/// Prints one title's scoreboard state from the daemon at `address`.
pub fn status(address: SocketAddr, input: u128) -> AppResult<()> {
    let input = input_id(input)?;
    let response = remote::scoreboard_state(address, input)?;
    print_state(input, &response);
    Ok(())
}

/// Initializes a title's scoreboard from a sport preset and prints it.
#[allow(clippy::too_many_arguments)] // one init payload
pub fn init(
    address: SocketAddr,
    input: u128,
    preset: ScoreboardPreset,
    home_name: String,
    home_abbreviation: String,
    away_name: String,
    away_abbreviation: String,
    key: Option<String>,
    expected_revision: Option<u64>,
) -> AppResult<()> {
    let input = input_id(input)?;
    remote::scoreboard_command(
        address,
        input,
        ScoreboardOperation::Init {
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        },
        key,
        expected_revision,
    )?;
    let response = remote::scoreboard_state(address, input)?;
    print_state(input, &response);
    Ok(())
}

/// Applies external `key = value` scoreboard actions and prints the state.
pub fn action(
    address: SocketAddr,
    input: u128,
    entries: Vec<ScoreboardEntry>,
    key: Option<String>,
    expected_revision: Option<u64>,
) -> AppResult<()> {
    let input = input_id(input)?;
    if entries.is_empty() {
        return Err(AppFailure("a scoreboard action needs at least one key=value".into()).into());
    }
    let current = remote::scoreboard_state(address, input)?;
    let Some(state) = current.state else {
        return Err(AppFailure(format!("title input {input} has no scoreboard")).into());
    };
    remote::scoreboard_command(
        address,
        input,
        ScoreboardOperation::Action {
            expected_revision: state.revision,
            entries,
        },
        key,
        expected_revision,
    )?;
    let response = remote::scoreboard_state(address, input)?;
    print_state(input, &response);
    Ok(())
}

fn print_state(input: fm_types::InputId, response: &ScoreboardStateResponse) {
    let Some(state) = &response.state else {
        println!(
            "scoreboard: input={input} present=false frame={}",
            response.frame
        );
        return;
    };
    println!(
        "scoreboard: input={input} present=true frame={} revision={} period={}",
        response.frame, state.revision, state.period
    );
    println!(
        "home: name={:?} abbreviation={:?} score={} player={} roster=[{}]",
        state.home.name,
        state.home.abbreviation,
        state.home.score,
        state.home.player.as_deref().unwrap_or("-"),
        state.home.roster.join(", "),
    );
    println!(
        "away: name={:?} abbreviation={:?} score={} player={} roster=[{}]",
        state.away.name,
        state.away.abbreviation,
        state.away.score,
        state.away.player.as_deref().unwrap_or("-"),
        state.away.roster.join(", "),
    );
    println!(
        "clock: display={} value_ms={} running={}",
        state.clock.display, state.clock.value_ms, state.clock.running
    );
    if let Some(shot) = &state.shot_clock {
        print_clock("shot_clock", shot);
    } else {
        println!("shot_clock: none");
    }
}

fn print_clock(name: &str, clock: &ScoreboardClockStatus) {
    println!(
        "{name}: display={} value_ms={} running={}",
        clock.display, clock.value_ms, clock.running
    );
}
