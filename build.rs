//! Lets the built binary find the IBM MQ client libraries at run time.
//! The MQ client is taken from MQ_HOME, or /opt/mqm (macOS and Linux) when unset.

fn main() {
    println!("cargo:rerun-if-env-changed=MQ_HOME");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" || target_os == "linux" {
        let home = std::env::var("MQ_HOME").unwrap_or_else(|_| "/opt/mqm".into());
        println!("cargo:rustc-link-arg=-Wl,-rpath,{home}/lib64");
    }
}
