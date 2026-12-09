//! Embeds the Windows resources: icon, version info (from Cargo.toml) and the manifest.
//! The manifest matters: Windows 8+ compatibility is required for layered child windows,
//! plus per-monitor DPI awareness and Common Controls v6 (tooltip styling).

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <assemblyIdentity type="win32" name="TaskbarRadioAtlasBsk" version="1.0.0.0"/>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
    </application>
  </compatibility>
  <asmv3:application>
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </asmv3:windowsSettings>
  </asmv3:application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/countries.json");
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read("assets/countries.json").expect("read countries"))
            .expect("parse countries");
    let mut data = Vec::new();
    fn number(data: &mut Vec<u8>, value: usize) {
        data.extend_from_slice(&(value as u32).to_le_bytes());
    }
    fn text(data: &mut Vec<u8>, value: &str) {
        number(data, value.len());
        data.extend_from_slice(value.as_bytes());
    }
    let features = json["features"].as_array().expect("features");
    number(&mut data, features.len());
    for feature in features {
        text(&mut data, feature["properties"]["name"].as_str().unwrap_or(""));
        text(&mut data, feature["properties"]["code"].as_str().unwrap_or(""));
        let geometry = &feature["geometry"];
        let coordinates = geometry["coordinates"].as_array().expect("coordinates");
        let polygons: Vec<&serde_json::Value> =
            if geometry["type"] == "Polygon" { vec![&geometry["coordinates"]] } else { coordinates.iter().collect() };
        number(&mut data, polygons.len());
        for polygon in polygons {
            let rings = polygon.as_array().expect("rings");
            number(&mut data, rings.len());
            for ring in rings {
                let points = ring.as_array().expect("points");
                number(&mut data, points.len());
                for point in points {
                    for coordinate in &point.as_array().expect("point")[..2] {
                        data.extend_from_slice(&(coordinate.as_f64().expect("coordinate") as f32).to_le_bytes());
                    }
                }
            }
        }
    }
    std::fs::write(std::path::Path::new(&std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("countries.bin"), data)
        .expect("write countries");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set_manifest(MANIFEST)
            .set("FileDescription", "taskbar-radio-atlas-bsk")
            .set("ProductName", "taskbar-radio-atlas-bsk")
            .set("LegalCopyright", "© 2026 bsk-iT. MIT License.");
        res.compile().expect("failed to compile Windows resources (is the Windows SDK installed?)");
    }
}
