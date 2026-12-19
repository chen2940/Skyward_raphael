//! The phone's own programs that use the keys its secure world keeps.
//! Which they are and how each is started is read from the installed
//! system's own partitions, as its init and its service directories read
//! them, so no phone is told of them by hand, and a system that names them
//! otherwise after an update is followed as it is.

use anyhow::{Context, Result};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use skyward_crypto::keymaster::DEVICE as LEGACY_KEYMASTER;
const LEGACY_GATEKEEPER: &str = "android.hardware.gatekeeper@1.0::IGatekeeper";
const LEGACY_INSTANCE: &str = "default";

pub fn report_legacy() -> Result<()> {
    let entries = skyward_block::fstab::read("/data")?;
    anyhow::ensure!(skyward_crypto::encryption::legacy_qti_ice(&entries), "the mounted vendor fstab does not describe /data with fileencryption=ice,wrappedkey");
    println!("/data: legacy Qualcomm ICE (wrapped keys)");
    report_qsee_environment();
    let hardware = skyward_binder::driver::Binder::hardware().context("open hwbinder; the stock HIDL services cannot be reached without it")?;
    let registered = skyward_binder::hidl::names(&hardware).context("query hwservicemanager")?;
    let mut ready = true;
    for descriptor in ["vendor.qti.hardware.qseecom@1.0::IQSEECom", LEGACY_KEYMASTER, LEGACY_GATEKEEPER] {
        let interface = format!("{descriptor}/{LEGACY_INSTANCE}");
        let found = registered.contains(&interface);
        ready &= found;
        println!("{interface}: {}", if found { "registered" } else { "not registered" });
    }
    anyhow::ensure!(ready, "one or more stock HIDL services are unavailable");

    let keymaster = skyward_binder::hidl::find(&hardware, LEGACY_KEYMASTER, LEGACY_INSTANCE)?.context("stock Keymaster stopped after registration")?;
    let info = keymaster.transact(1, &skyward_binder::hidl::Message::call(LEGACY_KEYMASTER)).context("call Keymaster 4.0 getHardwareInfo")?;
    let level = skyward_binder::hidl::security_level(info.bytes()).context("read Keymaster 4.0 hardware information")?;
    anyhow::ensure!(level == 1, "expected the default Keymaster to use the TEE (security level 1), found {level}");
    println!("Keymaster 4.0: getHardwareInfo answered from the TEE");

    let gatekeeper = skyward_binder::hidl::find(&hardware, LEGACY_GATEKEEPER, LEGACY_INSTANCE)?.context("stock Gatekeeper stopped after registration")?;
    let descriptor = skyward_binder::hidl::describes(&gatekeeper)?;
    anyhow::ensure!(descriptor == LEGACY_GATEKEEPER, "unexpected Gatekeeper interface: {descriptor}");
    println!("Gatekeeper 1.0: interfaceDescriptor answered");
    Ok(())
}

pub fn probe_legacy_data(mount: &Path, check_ce: bool) -> Result<()> {
    use skyward_crypto::{keymaster::Keymaster, legacy_ice};
    anyhow::ensure!(mount.is_absolute() && mount != Path::new("/data"), "use a dedicated absolute mount point");
    let hardware = skyward_binder::driver::Binder::hardware()?;
    let service = Keymaster::open(&hardware)?;
    service.initialize_hmac(&hardware)?;
    println!("Keymaster 4.0 completed HMAC initialization");
    let device = legacy_ice::mount_read_only(mount)?;
    let result = (|| {
        println!("Mounted {} read-only", device.display());
        if check_ce {
            legacy_ice::probe_owner_ce(&hardware, &service, mount)?;
            println!("Owner's credential-encrypted files and internal storage are accessible");
            return Ok(());
        }
        legacy_ice::open_shared(&service, mount)?;
        println!("Installed the shared fscrypt v1 key matching the recorded descriptor");
        let users = legacy_ice::open_user_de(&service, mount)?;
        println!("Installed device-encrypted keys for users {users:?}");
        Ok(())
    })();
    let closed = skyward_block::mount::umount(mount);
    result.and(closed)
}

/// Report the device nodes and service properties needed by QSEE. Reading
/// node metadata follows symlinks without opening any partition.
fn report_qsee_environment() {
    for (path, kind) in [
        ("/dev/qseecom", "character"),
        ("/dev/ion", "character"),
        ("/dev/block/bootdevice/by-name/ssd", "block"),
    ] {
        match std::fs::metadata(path) {
            Ok(node) => {
                let device_type = node.file_type();
                let valid = match kind {
                    "block" => device_type.is_block_device(),
                    _ => device_type.is_char_device(),
                };
                if valid {
                    println!("{path}: {:04o} uid={} gid={}", node.mode() & 0o7777, node.uid(), node.gid());
                } else {
                    println!("{path}: not a {kind} device");
                }
            }
            Err(error) => println!("{path}: {error}"),
        }
    }
    for property in ["hwservicemanager.ready", "init.svc.qseecomd", "vendor.sys.listeners.registered", "sys.listeners.registered"] {
        println!("{property}: {}", skyward_sys::prop(property).as_deref().unwrap_or("unset"));
    }
}
