//! Connect the window with the use cases.

mod controller;
mod cover;
mod download;
mod present;
#[cfg(test)]
mod tests;

/// Code generated from the `.slint` files.
#[allow(unsafe_code, clippy::all, clippy::pedantic, unreachable_pub, missing_debug_implementations)]
mod generated {
    slint::include_modules!();
}

use std::rc::Rc;

use slint::{CloseRequestResponse, ComponentHandle, PlatformError};

use controller::Controller;
use generated::MainWindow;
use video_downloader::app::Application;

/// Show the window until the user closes it.
pub fn run(application: Application) -> Result<(), PlatformError> {
    let window = MainWindow::new()?;
    let controller = connect(&window, application);
    controller.warm_up();
    window.show()?;
    window.invoke_focus_link();
    slint::run_event_loop()?;
    controller.finish();
    window.hide()
}

fn connect(window: &MainWindow, application: Application) -> Rc<Controller> {
    let controller = Rc::new(Controller::new(window, application));
    macro_rules! connect {
        ($($event:ident => $action:ident),* $(,)?) => {$(
            let target = Rc::clone(&controller);
            window.$event(move || target.$action());
        )*};
    }
    connect! {
        on_edited => clear_video,
        on_submitted => submit,
        on_paste => paste,
        on_inspect => inspect,
        on_download => download,
        on_cancel => ask_to_cancel,
        on_retry => retry,
        on_new_link => reset,
        on_open_folder => open_folder,
        on_open_settings => open_settings,
        on_browse => browse,
        on_save_settings => save_settings,
        on_confirmed => confirm,
    }
    let target = Rc::clone(&controller);
    window.window().on_close_requested(move || {
        if target.may_close() { CloseRequestResponse::HideWindow } else { CloseRequestResponse::KeepWindowShown }
    });
    controller.reset();
    controller
}
