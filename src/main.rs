use gtk::{gio, prelude::*};
use splash_virtuals::{gui, ui, APP_ID};

fn main() -> gtk::glib::ExitCode {
    let app = ui::application(APP_ID, gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    app.connect_startup(gui::startup);
    app.connect_command_line(|app, line| {
        let args: Vec<String> = line.arguments().iter().skip(1).map(|a| a.to_string_lossy().into()).collect();
        gui::command(app, &args, line.cwd());
        0
    });
    app.run()
}
