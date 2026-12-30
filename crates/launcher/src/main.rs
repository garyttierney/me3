#![windows_subsystem = "windows"]

use std::{panic::AssertUnwindSafe, process};

use me3_ipc::{
    bridge::BridgeToParent,
    message::ArchivedMsgToChild,
    request::{Request, RequestId},
};
use me3_launcher_attach_protocol::LaunchResult;
use rkyv::api::high::deserialize;
use tracing::{info, info_span, instrument};

use crate::game::Game;

mod game;
mod steam;
mod wine;

#[instrument(err, skip_all)]
fn run(bridge: BridgeToParent) -> eyre::Result<()> {
    info!("Launcher started");

    let launch_request = {
        let mut recv_span = bridge.enter_recv_span()?;
        let msg = recv_span.recv()?;

        match &*msg {
            ArchivedMsgToChild::Request(req) => {
                deserialize::<(RequestId, Request), rkyv::rancor::Error>(req)?
            }
            ArchivedMsgToChild::Exit => process::exit(1),
        }
    };

    let mut game = Game::new();

    bridge.fulfill_unarchived(launch_request, {
        let mut game = AssertUnwindSafe(&mut game);
        move |request| game.launch(request)
    })?;

    game.join()?;

    Ok(())
}

fn main() -> eyre::Result<()> {
    me3_telemetry::install_error_handler();

    let bridge = me3_ipc::bridge::to_parent()?;
    bridge.init_subscriber();

    me3_telemetry::with_root_span(info_span!("launcher"), "run", || run(bridge))
}
