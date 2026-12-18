use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

#[cfg(target_os = "android")]
pub fn set(on: bool) -> Result<()> {
    set_at(Path::new("/sys/class/leds"), on)
}

fn set_at(leds: &Path, on: bool) -> Result<()> {
    let (led, switch) = [
        ("flashlight", None),
        ("led:torch_0", Some("led:switch_0")),
        ("led:torch_1", Some("led:switch_1")),
        ("led:torch", Some("led:switch")),
        ("torch", None),
        ("white:torch", None),
    ]
    .into_iter()
    .find(|(led, _)| leds.join(led).join("brightness").is_file())
    .context("no Raphael flashlight control found")?;
    let directory = leds.join(led);
    let brightness = directory.join("brightness");
    let switch = switch
        .map(|name| leds.join(name).join("brightness"))
        .filter(|path| path.is_file());
    if on {
        let maximum: u32 = fs::read_to_string(directory.join("max_brightness"))?
            .trim()
            .parse()?;
        ensure!(maximum > 0, "flashlight brightness range is empty");
        fs::write(&brightness, format!("{}\n", maximum.min(50)))?;
        if let Some(switch) = switch
            && let Err(error) = fs::write(switch, b"1\n")
        {
            let _ = fs::write(&brightness, b"0\n");
            return Err(error).context("turn on the flashlight switch");
        }
    } else {
        let switched = switch.map(|path| fs::write(path, b"0\n")).transpose();
        fs::write(&brightness, b"0\n")?;
        switched?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn led(leds: &Path, name: &str, maximum: &str) -> PathBuf {
        let directory = leds.join(name);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("max_brightness"), maximum).unwrap();
        let brightness = directory.join("brightness");
        fs::write(&brightness, "0\n").unwrap();
        brightness
    }

    #[test]
    fn prefers_the_driver_control_for_both_emitters() {
        let leds = tempfile::tempdir().unwrap();
        let first = led(leds.path(), "led:torch_0", "500\n");
        let second = led(leds.path(), "led:torch_1", "500\n");
        let flashlight = led(leds.path(), "flashlight", "750\n");

        set_at(leds.path(), true).unwrap();
        assert_eq!(fs::read_to_string(&flashlight).unwrap(), "50\n");
        for path in [first, second] {
            assert_eq!(fs::read_to_string(path).unwrap(), "0\n");
        }
        set_at(leds.path(), false).unwrap();
        assert_eq!(fs::read_to_string(flashlight).unwrap(), "0\n");
    }

    #[test]
    fn keeps_individual_control_when_the_combined_node_is_missing() {
        let leds = tempfile::tempdir().unwrap();
        let torch = led(leds.path(), "led:torch_0", "30\n");
        let switch = led(leds.path(), "led:switch_0", "1\n");

        set_at(leds.path(), true).unwrap();
        assert_eq!(fs::read_to_string(&torch).unwrap(), "30\n");
        assert_eq!(fs::read_to_string(&switch).unwrap(), "1\n");
        set_at(leds.path(), false).unwrap();
        assert_eq!(fs::read_to_string(torch).unwrap(), "0\n");
        assert_eq!(fs::read_to_string(switch).unwrap(), "0\n");
    }
}
