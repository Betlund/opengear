//! OpenGear application entry point.

fn main() -> glib::ExitCode {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,opengear=info"),
    )
    .format_timestamp_millis()
    .init();
    let options = opengear::app::Options::parse();
    opengear::app::run(options)
}
