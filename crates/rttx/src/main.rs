//! rttx: a tiling terminal whose panes live on servers and outlive it.

mod app;
mod desktop;
mod drawer;
mod icons;
mod keys;
mod links;
mod paint;
#[cfg(test)]
mod screens;
mod sidebar;
mod terminal;
#[cfg(test)]
mod testing;
mod text;
mod tiles;
mod view;
mod workspace;

use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::ExitCode;

use rttx_client::{Identity, locate_server};
use rttx_model::colors;
use rttx_model::hosts::Hosts;
use rttx_model::library::Library;
use rttx_model::session::Session;
use rttx_model::settings::Settings;
use rttx_model::store::{Paths, StoreError};
use uuid::Uuid;

use crate::app::{App, Flags};
use crate::workspace::Workspace;

/// Reads a part of the state, or starts it anew when it cannot be read.
/// The problem is kept for the user to see.
fn load<T: Default>(loaded: Result<T, StoreError>, problems: &mut Vec<String>) -> T {
    loaded.unwrap_or_else(|error| {
        problems.push(error.to_string());
        T::default()
    })
}

/// The identifier this client keeps across runs, by which servers know
/// that panes it held before are its own.
fn client_id(file: &Path) -> Uuid {
    let known = std::fs::read_to_string(file)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    known.unwrap_or_else(|| {
        let id = Uuid::now_v7();
        if let Err(error) = rttx_model::store::write_atomic(file, id.to_string().as_bytes()) {
            tracing::warn!(%error, "could not keep the client's identifier");
        }
        id
    })
}

/// The name of this computer, as other clients see the holder of a pane.
fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "rttx".to_owned())
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("RTTX_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let paths = Paths::from_env(
        |name| std::env::var(name).ok(),
        rustix::process::getuid().as_raw(),
    );
    // Where `ssh` keeps the sockets of its shared connections.
    let made = DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&paths.runtime);
    if let Err(error) = made {
        tracing::warn!(%error, directory = %paths.runtime.display(), "could not create");
    }
    let mut problems = Vec::new();
    let settings: Settings = load(Settings::load(&paths.settings_file()), &mut problems);
    let hosts: Hosts = load(Hosts::load(&paths.hosts_file()), &mut problems);
    let library: Library = load(Library::load(&paths.library_file()), &mut problems);
    let session: Session = load(Session::load(&paths.session_file()), &mut problems);

    let mut workspace = Workspace::new(settings, hosts, library, session, colors::nightfall());
    if let Some(problem) = problems.into_iter().next() {
        workspace.notice = Some(problem);
    }
    let variable = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    workspace.set_user(variable("HOME"), variable("USER"));

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "could not start the runtime");
            return ExitCode::FAILURE;
        }
    };
    let flags = Flags {
        workspace,
        identity: Identity {
            name: host_name(),
            id: client_id(&paths.state.join("client-id")),
        },
        paths,
        server: locate_server(),
        runtime: runtime.handle().clone(),
    };

    let size = flags
        .workspace
        .session
        .window
        .map_or(app::DEFAULT_WINDOW, |(width, height)| {
            #[expect(clippy::cast_precision_loss, reason = "window sizes are small")]
            cosmic::iced::Size::new(width as f32, height as f32)
        });
    let mut window = cosmic::app::Settings::default().size(size).size_limits(
        cosmic::iced::Limits::NONE
            .min_width(240.0)
            .min_height(160.0),
    );
    // The toolkit's own widgets take their icons from the desktop.
    let icons = desktop::icon_directories(|name| std::env::var(name).ok());
    if let Some(theme) = desktop::icon_theme(&icons, Path::is_file) {
        window = window.default_icon_theme(theme);
    }
    match cosmic::app::run::<App>(window, flags) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the application failed");
            ExitCode::FAILURE
        }
    }
}
