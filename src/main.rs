use cpui::Options;
use mqutil::{app::MqUtil, settings::Settings};

fn main() -> Result<(), cpui::Error> {
    let options = Options::new("mqutil").size(1100, 820).min_size(820, 600);
    cpui::run(options, MqUtil::new(Settings::default_path()))
}
