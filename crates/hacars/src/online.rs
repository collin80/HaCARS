//! Joining a team on a server, and coming back.
//!
//! The game plays through whichever [`Link`](hacars_world::link::Link) is in [`Sim`]. At
//! first that's a session in this process. Joining a team puts one to the server in its
//! place, and leaving the team starts a new session here.

use std::sync::Arc;

use bevy::prelude::*;
use hacars_world::duel::Opponent;
use hacars_world::link::LinkStatus;
use hacars_world::net::client::{Connecting, Login};
use hacars_world::runner::{LocalLink, SimHandle};
use hacars_world::session::Session;

use crate::devtools::Shortcut;
use crate::game::{Game, Start};
use crate::settings::Settings;
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::TRAFFIC;
use crate::sync::{FrameSet, Latest, NetRes, Sim, pull};
use crate::ui::title::Page;

/// What the game knows and wants about servers.
#[derive(Default)]
pub struct Online {
    /// Whether the session is on a server, even if that can't be reached just now.
    pub on: bool,
    /// The player wants to join this team.
    pub join: Option<Login>,
    pub joining: bool,
    /// Why joining failed.
    pub error: Option<String>,
    /// The player wants to leave the team, for this page of the title screen.
    pub leave: Option<Page>,
    /// The connection was lost and has just come back.
    pub back: bool,
}

/// The connection being made, and the SocketCAN interfaces that any session is bridged to.
#[derive(Resource)]
pub struct Connector {
    ifaces: Vec<String>,
    connecting: Option<Connecting>,
    lost: bool,
}

impl Connector {
    pub fn new(ifaces: Vec<String>) -> Self {
        Self { ifaces, connecting: None, lost: false }
    }

    /// A session in this process, with nothing but traffic.
    pub fn local(&self, net: Arc<RoadNetwork>, city: City, seed: u64, traffic: usize) -> (LocalLink, SimHandle) {
        let sim = SimHandle::spawn(Session::new(net, city, seed, traffic), self.ifaces.clone());
        (sim.connect("You"), sim)
    }
}

pub struct OnlinePlugin;

impl Plugin for OnlinePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, change_link.in_set(FrameSet::Pull).before(pull));
    }
}

fn change_link(
    mut connector: ResMut<Connector>,
    mut game: ResMut<Game>,
    mut sim: ResMut<Sim>,
    mut latest: ResMut<Latest>,
    mut shortcut: ResMut<Shortcut>,
    net: Res<NetRes>,
    mut settings: ResMut<Settings>,
) {
    if let Some(login) = game.online.join.take() {
        connector.connecting = Some(Connecting::begin(login, connector.ifaces.clone()));
        (game.online.joining, game.online.error) = (true, None);
    }
    // While something is being started, the connection waits.
    let result = if game.busy() { None } else { connector.connecting.as_ref().and_then(Connecting::poll) };
    if let Some(result) = result {
        connector.connecting = None;
        game.online.joining = false;
        match result {
            Ok(link) if game.at_title => {
                let login = link.login();
                if !login.code.is_empty() && (&settings.team, &settings.code) != (&login.team, &login.code) {
                    // The way back into the event is the team's code.
                    (settings.team, settings.code) = (login.team, login.code);
                    if let Err(e) = settings.save() {
                        game.notice = Some(format!("Couldn't save your settings: {e}"));
                    }
                }
                sim.0 = Box::new(link);
                shortcut.0 = None;
                latest.forget();
                game.change_session(true);
                if std::env::var("HACARS_MISSION").is_ok_and(|id| id == "lockdown-team") {
                    game.pending = Some(Start::Lockdown(Opponent::Team)); // for screenshots
                }
            }
            Ok(_) => game.notice = Some("You didn't join the team, because you've started a game here.".into()),
            Err(why) => game.online.error = Some(why),
        }
    }

    match sim.0.status() {
        LinkStatus::Closed(why) => {
            game.notice = Some(format!("The connection to the server was lost. {why}"));
            game.online.leave = Some(Page::Main);
        }
        LinkStatus::Lost { .. } => connector.lost = true,
        LinkStatus::Online { .. } if connector.lost => {
            connector.lost = false;
            game.online.back = true;
        }
        _ => {}
    }

    if let Some(page) = game.online.leave.take() {
        let (link, handle) = connector.local(Arc::clone(&net.0), game.city_shown(), game.seed, TRAFFIC);
        sim.0 = Box::new(link);
        shortcut.0 = Some(handle.backdoor());
        connector.lost = false;
        latest.forget();
        game.change_session(false);
        game.pending = Some(Start::Title(page));
    }
}
