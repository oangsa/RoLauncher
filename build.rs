fn main() {
    println!("cargo:rerun-if-changed=assets/RoLauncher.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/RoLauncher.ico")
            .set("ProductName", "RoLauncher")
            .set("FileDescription", "RoLauncher account launcher")
            .set("OriginalFilename", "RoLauncher.exe")
            .set("CompanyName", "oangsa")
            .set_manifest(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
</assembly>"#)
            .compile()
            .expect("Unable to embed the Windows app icon/version resources");
    }
}
