//! Judgements over disk observations. Pure: no command, file or clock.
//!
//! `macos` collects the observations (hdiutil, diskutil and lsof, and the
//! mount table, mounted volumes and device nodes that `darwin` reads) and
//! asks these functions whether a device is ours, mounted, in use or gone.

use std::collections::HashSet;
use std::path::Path;
use std::process::Output;

use serde_json::Value;

use super::Volume;

const MIB: u64 = 1024 * 1024;

pub(super) fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("missing disk property {key}"))
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing disk inventory {key}"))
}

pub(super) fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(offset, byte)| {
            if matches!(offset, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

pub(super) fn disk_identifier(device: &str) -> bool {
    device.strip_prefix("disk").is_some_and(|suffix| {
        suffix
            .split('s')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    })
}

pub(super) fn whole_disk(device: &str) -> bool {
    disk_identifier(device) && !device[4..].contains('s')
}

/// A plist that hdiutil or diskutil printed, as a JSON value. Binary
/// `<data>` (hdiutil's image aliases) becomes an array of byte values, a
/// type no ownership field uses. Malformed input, including `<data>` that
/// is not base64, is an error.
pub(super) fn parse_plist(bytes: &[u8]) -> Result<Value, String> {
    let value: plist::Value =
        plist::from_bytes(bytes).map_err(|error| format!("invalid plist: {error}"))?;
    serde_json::to_value(value).map_err(|error| format!("invalid plist: {error}"))
}

/// The device identifiers of one `hdiutil attach` or `hdiutil info` image.
pub(super) fn device_entries(image: &Value) -> Result<Vec<&str>, String> {
    list(image, "system-entities")?
        .iter()
        .map(|entity| {
            field(entity, "dev-entry")?
                .strip_prefix("/dev/")
                .filter(|device| disk_identifier(device))
                .ok_or_else(|| "invalid image device".into())
        })
        .collect()
}

/// The single whole disk that `hdiutil attach` reported.
pub(super) fn attached_raw(attached: &Value) -> Result<String, String> {
    let mut whole = device_entries(attached)?
        .into_iter()
        .filter(|device| whole_disk(device));
    let raw = whole.next().ok_or("missing attached RAM device")?;
    if whole.next().is_some() {
        return Err("ambiguous attached RAM device".into());
    }
    Ok(raw.to_owned())
}

pub(super) struct Image<'a> {
    pub(super) ram: bool,
    pub(super) devices: Vec<&'a str>,
}

/// The images of `hdiutil info`. A device listed twice makes the whole
/// inventory untrustworthy.
pub(super) fn images(inventory: &Value) -> Result<Vec<Image<'_>>, String> {
    let mut seen = HashSet::new();
    list(inventory, "images")?
        .iter()
        .map(|item| {
            let path = field(item, "image-path")?;
            let devices = device_entries(item)?;
            if devices.is_empty() || !devices.iter().all(|device| seen.insert(*device)) {
                return Err("incomplete or ambiguous image inventory".into());
            }
            Ok(Image {
                ram: path.starts_with("ram://"),
                devices,
            })
        })
        .collect()
}

pub(super) fn image_has(images: &[Image<'_>], raw: &str) -> bool {
    images.iter().any(|image| image.devices.contains(&raw))
}

/// `raw` is a RAM image whose only other devices are `siblings`.
pub(super) fn require_ram_image(
    raw: &str,
    siblings: &[&str],
    images: &[Image<'_>],
) -> Result<(), String> {
    if !images.iter().any(|image| {
        image.ram
            && image.devices.contains(&raw)
            && image
                .devices
                .iter()
                .all(|device| *device == raw || siblings.contains(device))
    }) {
        return Err(format!("RAM image ownership uncertain for {raw}"));
    }
    Ok(())
}

/// Every RAM image's own device is one of `live_raws`. hdiutil lists the
/// image device before its synthesized containers and volumes; a related
/// device is not enough.
pub(super) fn ram_images_claimed(images: &[Image<'_>], live_raws: &HashSet<String>) -> bool {
    images.iter().filter(|image| image.ram).all(|image| {
        image
            .devices
            .first()
            .is_some_and(|device| whole_disk(device) && live_raws.contains(*device))
    })
}

/// No disk device node in /dev (the set `diskutil list` shows) or device
/// in any image is one of `devices` or a slice of one. Nodes that are not
/// disks are ignored.
pub(super) fn devices_absent(devices: &[&str], images: &[Image<'_>], nodes: &[String]) -> bool {
    let matches = |observed: &str| {
        devices.iter().any(|device| {
            observed == *device
                || observed
                    .strip_prefix(device)
                    .is_some_and(|rest| rest.starts_with('s'))
        })
    };
    !nodes
        .iter()
        .filter(|node| disk_identifier(node))
        .any(|node| matches(node))
        && !images
            .iter()
            .any(|image| image.devices.iter().any(|device| matches(device)))
}

/// The container that `diskutil apfs createContainer <raw>` reports: every
/// line naming the new container names the same whole disk, not `raw`.
pub(super) fn created_container(output: &str, raw: &str) -> Result<String, String> {
    let mut named = output.lines().filter_map(|line| {
        line.trim()
            .strip_prefix("Disk from APFS operation: ")
            .or_else(|| line.trim().strip_prefix("Created new APFS Container "))
    });
    let first = named.next().ok_or("createContainer named no container")?;
    if !whole_disk(first) || first == raw || named.any(|other| other != first) {
        return Err("createContainer named an unexpected container".into());
    }
    Ok(first.to_owned())
}

pub(super) fn container_for<'a>(inventory: &'a Value, raw: &str) -> Result<&'a Value, String> {
    let mut matched = None;
    for container in list(inventory, "Containers")? {
        let stores = list(container, "PhysicalStores")?;
        let stores = stores
            .iter()
            .map(|entry| field(entry, "DeviceIdentifier"))
            .collect::<Result<Vec<_>, _>>()?;
        if stores.contains(&raw) {
            if stores.len() != 1 || matched.is_some() {
                return Err("RAM volume has ambiguous APFS physical stores".into());
            }
            matched = Some(container);
        }
    }
    matched.ok_or_else(|| format!("APFS container for {raw} is absent"))
}

/// The one volume named `name` in the container whose only store is `raw`.
pub(super) fn volume_for(inventory: &Value, raw: &str, name: &str) -> Result<Volume, String> {
    let container = container_for(inventory, raw)?;
    let reference = field(container, "ContainerReference")?;
    let [volume] = list(container, "Volumes")? else {
        return Err("RAM container must have exactly one volume".into());
    };
    let device = field(volume, "DeviceIdentifier")?;
    let uuid = field(volume, "APFSVolumeUUID")?;
    if !whole_disk(reference)
        || reference == raw
        || !disk_identifier(device)
        || !device
            .strip_prefix(reference)
            .is_some_and(|rest| rest.starts_with('s'))
        || !valid_uuid(uuid)
        || field(volume, "Name")? != name
    {
        return Err("unexpected APFS volume identity".into());
    }
    Ok(Volume {
        raw: raw.into(),
        container: reference.into(),
        device: device.into(),
        uuid: uuid.into(),
        name: name.into(),
    })
}

/// The volume named `name` on the container whose only store is `raw`.
/// None when no container uses `raw` or the container has no volume yet.
pub(super) fn named_volume(
    inventory: &Value,
    raw: &str,
    name: &str,
) -> Result<Option<Volume>, String> {
    let mut used = false;
    for container in list(inventory, "Containers")? {
        for store in list(container, "PhysicalStores")? {
            used |= field(store, "DeviceIdentifier")? == raw;
        }
    }
    if !used || list(container_for(inventory, raw)?, "Volumes")?.is_empty() {
        return Ok(None);
    }
    volume_for(inventory, raw, name).map(Some)
}

/// `observed` is the same volume as `recorded`.
pub(super) fn same_volume(recorded: &Volume, observed: &Volume) -> Result<(), String> {
    if observed.container != recorded.container
        || observed.device != recorded.device
        || !observed.uuid.eq_ignore_ascii_case(&recorded.uuid)
    {
        return Err("recorded APFS volume no longer matches".into());
    }
    Ok(())
}

pub(super) fn mount_path(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|path| {
            path.starts_with('/') && !path.starts_with("/Volumes/") && *path != "/Volumes"
        })
        .filter(|path| !path.contains(['\n', '\r', '\\']))
        .ok_or_else(|| "unsafe RAM mount path".into())
}

/// One entry of the mount table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mount {
    /// The device, such as `/dev/disk20s1`.
    pub(super) from: String,
    /// The mount point.
    pub(super) on: String,
    pub(super) fstype: String,
}

/// The filesystem at a mount point and the identity of its volume, read
/// together from one open descriptor of that mount point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MountedVolume {
    pub(super) mount: Mount,
    pub(super) uuid: String,
    pub(super) name: String,
}

/// Whether `device` is mounted at `path` in the mount table. Anything else
/// at or below `path`, or `device` elsewhere, is an error.
pub(super) fn mount_observation(
    mounts: &[Mount],
    path: &str,
    device: Option<&str>,
) -> Result<bool, String> {
    if mounts.is_empty() {
        return Err("empty mount table".into());
    }
    let mut found = false;
    for entry in mounts {
        let expected_device = device.is_some() && entry.from.strip_prefix("/dev/") == device;
        if entry.on == path && expected_device && !found {
            found = true;
        } else if expected_device || Path::new(&entry.on).starts_with(path) {
            return Err("unexpected device or additional filesystem at RAM mount".into());
        }
    }
    Ok(found)
}

/// The filesystem at `path` is `volume`: its device, an APFS type, and the
/// volume's recorded UUID and name.
pub(super) fn mount_identity(
    volume: &Volume,
    path: &str,
    mounted: &MountedVolume,
) -> Result<(), String> {
    if mounted.mount.on != path
        || mounted.mount.from.strip_prefix("/dev/") != Some(volume.device.as_str())
        || mounted.mount.fstype != "apfs"
        || !mounted.uuid.eq_ignore_ascii_case(&volume.uuid)
        || mounted.name != volume.name
    {
        return Err(format!(
            "unexpected APFS mount identity at {path}: found {} ({}) with UUID {} named {:?}; expected /dev/{} with UUID {} named {:?}",
            mounted.mount.from,
            mounted.mount.fstype,
            mounted.uuid,
            mounted.name,
            volume.device,
            volume.uuid,
            volume.name
        ));
    }
    Ok(())
}

/// `lsof` found no process and reported no error.
pub(super) fn require_unused(output: &Output, path: &str) -> Result<(), String> {
    if output.status.code() != Some(1) || !output.stdout.is_empty() || !output.stderr.is_empty() {
        return Err(format!(
            "RAM volume is in use or open files cannot be checked at {path}"
        ));
    }
    Ok(())
}

/// Physical memory (`hw.memsize`, in bytes) and the memory free now, from
/// the system-wide free percentage that `memory_pressure -Q` reports.
pub(super) fn host_memory(bytes: u64, pressure: &str) -> Result<super::Host, String> {
    let mut percentages = pressure.lines().filter_map(|line| {
        line.trim()
            .strip_prefix("System-wide memory free percentage:")
    });
    let free: u64 = percentages
        .next()
        .and_then(|raw| raw.trim().strip_suffix('%'))
        .and_then(|raw| raw.parse().ok())
        .ok_or("memory pressure unavailable")?;
    if free > 100 || percentages.next().is_some() || bytes < MIB {
        return Err("invalid memory pressure observation".into());
    }
    let physical_mib = bytes / MIB;
    Ok(super::Host {
        physical_mib,
        available_mib: physical_mib * free / 100,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plist_data_does_not_hide_other_image_identities() {
        let xml = |data: &str| {
            [
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>"#,
                "<key>images</key><array><dict>",
                "<key>image-alias</key>",
                data,
                "<key>image-path</key><string>/private/tmp/untitled.dmg</string>",
                "<key>system-entities</key><array><dict>",
                "<key>dev-entry</key><string>/dev/disk17</string>",
                "</dict></array></dict></array></dict></plist>",
            ]
            .concat()
        };
        let parsed = parse_plist(xml("<data>\n  YWxp\n  YXM=\n</data>").as_bytes()).unwrap();
        let images = images(&parsed).unwrap();
        assert_eq!(images.len(), 1);
        assert!(!images[0].ram);
        assert_eq!(images[0].devices, ["disk17"]);
        for invalid in ["<data>AA!=</data>", "<data>AAA", "<string>unterminated"] {
            assert!(parse_plist(xml(invalid).as_bytes()).is_err(), "{invalid}");
        }
    }

    fn mount(from: &str, on: &str) -> Mount {
        Mount {
            from: from.into(),
            on: on.into(),
            fstype: "apfs".into(),
        }
    }

    fn volume() -> Volume {
        Volume {
            raw: "disk19".into(),
            container: "disk20".into(),
            device: "disk20s1".into(),
            uuid: "77F81120-1F27-449F-B621-A57AA19B3A83".into(),
            name: "test-run".into(),
        }
    }

    const AT: &str = "/private/tmp/ramdisk-test/mount";

    #[test]
    fn the_mount_table_shows_only_the_volume_at_its_own_path() {
        let root = mount("/dev/disk2s1", "/");
        let ours = mount("/dev/disk20s1", AT);
        for (mounts, expected) in [
            (vec![root.clone()], Ok(false)),
            (vec![root.clone(), ours.clone()], Ok(true)),
            (vec![], Err(())),
            // The device mounted elsewhere, twice, or something else below the path.
            (
                vec![root.clone(), mount("/dev/disk20s1", "/Volumes/other")],
                Err(()),
            ),
            (vec![root.clone(), ours.clone(), ours.clone()], Err(())),
            (
                vec![
                    root.clone(),
                    ours.clone(),
                    mount("/dev/disk9s1", &format!("{AT}/inner")),
                ],
                Err(()),
            ),
            (vec![root.clone(), mount("/dev/disk9s1", AT)], Err(())),
        ] {
            assert_eq!(
                mount_observation(&mounts, AT, Some("disk20s1")).map_err(drop),
                expected,
                "{mounts:?}"
            );
        }
    }

    #[test]
    fn a_mount_is_the_volume_only_when_device_type_uuid_and_name_match() {
        let mounted = MountedVolume {
            mount: mount("/dev/disk20s1", AT),
            uuid: "77f81120-1f27-449f-b621-a57aa19b3a83".into(),
            name: "test-run".into(),
        };
        assert_eq!(mount_identity(&volume(), AT, &mounted), Ok(()));
        let changes: [fn(&mut MountedVolume); 5] = [
            |m| m.uuid = "00000000-0000-0000-0000-000000000001".into(),
            |m| m.name = "other".into(),
            |m| m.mount.fstype = "hfs".into(),
            |m| m.mount.from = "/dev/disk21s1".into(),
            |m| m.mount.on = "/private/tmp".into(),
        ];
        for change in changes {
            let mut other = mounted.clone();
            change(&mut other);
            assert!(mount_identity(&volume(), AT, &other).is_err(), "{other:?}");
        }
    }

    #[test]
    fn devices_are_absent_only_without_their_nodes_slices_or_images() {
        let nodes = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        let ours = ["disk19", "disk20", "disk20s1"];
        assert!(devices_absent(
            &ours,
            &[],
            &nodes(&["null", "disk0", "rdisk0", "disk190", "disk2s1"])
        ));
        for left in ["disk19", "disk20s1", "disk20s1s1", "disk19s2"] {
            assert!(
                !devices_absent(&ours, &[], &nodes(&["disk0", left])),
                "{left}"
            );
        }
        let image = Image {
            ram: true,
            devices: vec!["disk20s1"],
        };
        assert!(!devices_absent(&ours, &[image], &nodes(&["disk0"])));
    }

    #[test]
    fn host_memory_reads_physical_and_free_memory_and_rejects_unknown_pressure() {
        let physical = 64 * 1024 * MIB;
        for (pressure, expected) in [
            (
                "System-wide memory free percentage: 80%\n",
                Ok((65536, 52428)),
            ),
            (
                "System-wide memory free percentage: 10%\n",
                Ok((65536, 6553)),
            ),
            (
                "unavailable\n",
                Err("memory pressure unavailable".to_owned()),
            ),
        ] {
            assert_eq!(
                host_memory(physical, pressure).map(|host| (host.physical_mib, host.available_mib)),
                expected
            );
        }
    }

    #[test]
    fn create_container_names_one_new_whole_disk_other_than_its_store() {
        let output = |lines: &[&str]| lines.join("\n");
        let created = output(&[
            "Started APFS operation on disk19",
            "Created new APFS Container disk20",
            "Disk from APFS operation: disk20",
            "Finished APFS operation on disk19",
        ]);
        assert_eq!(created_container(&created, "disk19"), Ok("disk20".into()));
        for invalid in [
            output(&["Finished APFS operation on disk19"]),
            output(&[
                "Created new APFS Container disk20",
                "Disk from APFS operation: disk21",
            ]),
            output(&["Disk from APFS operation: disk20s1"]),
            output(&["Disk from APFS operation: disk19"]),
            output(&["Disk from APFS operation: disk20 extra"]),
        ] {
            assert!(created_container(&invalid, "disk19").is_err(), "{invalid}");
        }
    }

    #[test]
    fn refuses_to_detach_when_a_second_volume_shares_the_container() {
        let info = json!({
            "Containers": [{
                "ContainerReference": "disk20",
                "PhysicalStores": [{"DeviceIdentifier": "disk19"}],
                "Volumes": [
                    {"DeviceIdentifier": "disk20s1", "Name": "test-run", "APFSVolumeUUID": "77F81120-1F27-449F-B621-A57AA19B3A83"},
                    {"DeviceIdentifier": "disk20s2", "Name": "unrelated", "APFSVolumeUUID": "00000000-0000-4000-8000-000000000001"}
                ]
            }]
        });

        assert!(volume_for(&info, "disk19", "test-run").is_err());
    }
}
