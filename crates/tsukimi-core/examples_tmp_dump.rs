fn main() {
    println!("{}", toml::to_string_pretty(&tsukimi_core::settings::Settings::default()).unwrap());
}
