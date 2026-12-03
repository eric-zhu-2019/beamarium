fn main() {
    gpui_platform::application().run(|_cx| { println!("app launched"); std::process::exit(0); });
}
