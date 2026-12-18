use gtk4::{Application, ApplicationWindow, Label, glib, prelude::*};

fn main() -> glib::ExitCode {
    let app = Application::builder()
        .application_id("io.diskcleaner.DiskCleaner")
        .build();
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let label = Label::new(Some("DiskCleaner · 工程预览"));
        label.add_css_class("title-1");
        let window = ApplicationWindow::builder()
            .application(app)
            .title("DiskCleaner")
            .default_width(800)
            .default_height(520)
            .child(&label)
            .build();
        window.present();
    });
    app.run()
}
