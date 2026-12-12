use ultrax_platform::HardwareProfile;

fn main() {
    let profile = HardwareProfile::provisional_r36_ultra_x();
    println!(
        r#"{{"app":"ultrax-launcher","version":"{}","arch":"{}","profile":"{}","display":"{}x{}","rear_buttons":{}}}"#,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        profile.model_id,
        profile.display.width,
        profile.display.height,
        profile.independent_rear_buttons
    );
}
