use super::darwin;
use super::disk_model::{
    Image, Mount, MountedVolume, attached_raw, container_for, created_container, devices_absent,
    disk_identifier, field, host_memory, image_has, images, mount_identity, mount_observation,
    mount_path, named_volume, parse_plist, ram_images_claimed, require_ram_image, require_unused,
    same_volume, valid_uuid, volume_for, whole_disk,
};
use super::{DiskOps, Host, Mutation, Overrides, Volume};
use crate::test_ramdisk::deadline::Deadline;
use crate::test_ramdisk::process::{DiskCommandError, Operation, disk_command};
use crate::test_ramdisk::timed;
use serde_json::Value;
use std::{collections::HashSet, ffi::OsStr, path::Path, process::Output};

const HDIUTIL: &str = "/usr/bin/hdiutil";
const DISKUTIL: &str = "/usr/sbin/diskutil";
const LSOF: &str = "/usr/sbin/lsof";
/// In-process observations, named like commands in timing and test steps.
const GETFSSTAT: &str = "getfsstat";
const MOUNTED_AT: &str = "fgetattrlist";
const DEVICE_NODES: &str = "/dev";
const MEMORY_PRESSURE: &str = "/usr/bin/memory_pressure";
const MIB: u64 = 1024 * 1024;

/// The disk, observed and changed through the macOS commands.
pub(in crate::test_ramdisk) struct MacDisk;

impl DiskOps for MacDisk {
    fn boot_id(&self, _: Deadline) -> Result<String, String> {
        let boot = timed("observe:sysctl", || {
            darwin::sysctl_text("kern.bootsessionuuid")
        })?;
        let boot = boot.trim();
        if !valid_uuid(boot) {
            return Err("boot session UUID unavailable".into());
        }
        Ok(boot.to_ascii_lowercase())
    }

    fn booted_at(&self, _: Deadline) -> Result<std::time::SystemTime, String> {
        timed("observe:sysctl", || darwin::sysctl_time("kern.boottime"))
    }

    fn host(&self, deadline: Deadline) -> Result<Host, String> {
        let memory = timed("observe:sysctl", || darwin::sysctl_u64("hw.memsize"))?;
        let pressure = output_text(MEMORY_PRESSURE, &["-Q"], deadline)?;
        host_memory(memory, &pressure)
    }

    fn overrides(&self) -> Result<Overrides, String> {
        let (mib, volumes) =
            crate::heavy_check::test_ramdisk_overrides().map_err(|error| error.to_string())?;
        Ok(Overrides { mib, volumes })
    }

    fn attach(
        &self,
        mib: u64,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<String, String> {
        let sectors = mib
            .checked_mul(MIB / 512)
            .ok_or("RAM image size overflow")?;
        let image = format!("ram://{sectors}");
        let xml = mutate(
            HDIUTIL,
            &["attach", "-nomount", "-plist", &image],
            deadline,
            mark,
        )?;
        attached_raw(&decode_plist(HDIUTIL, &xml)?)
    }

    fn create_volume(
        &self,
        raw: &str,
        name: &str,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<Volume, String> {
        check_ram_image(raw, &[], deadline)?;
        let created = mutate(DISKUTIL, &["apfs", "createContainer", raw], deadline, mark)?;
        let container = created_container(&String::from_utf8_lossy(&created), raw)?;
        let container = container.as_str();
        // Only this container is listed: its one physical store must be raw.
        let listed = plist(DISKUTIL, &["apfs", "list", "-plist", container], deadline)?;
        if field(container_for(&listed, raw)?, "ContainerReference")? != container {
            return Err("invalid APFS container device".into());
        }
        mutate(
            DISKUTIL,
            &["apfs", "addVolume", container, "APFS", name, "-nomount"],
            deadline,
            mark,
        )?;
        let containers = plist(DISKUTIL, &["apfs", "list", "-plist", container], deadline)?;
        volume_for(&containers, raw, name)
    }

    fn mount(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<(), String> {
        let path = mount_path(path)?;
        if !whole_disk(&volume.container) || !disk_identifier(&volume.device) {
            return Err("invalid recorded APFS identifiers".into());
        }
        // create_volume observed this volume's image and APFS identity under
        // the same lock moments ago. The mount is bound to it afterwards by
        // the mounted filesystem's own UUID, and a release verifies both
        // again before any detach.
        if mount_table(path, Some(&volume.device))? {
            return Err("RAM volume was already mounted".into());
        }
        mutate(
            DISKUTIL,
            &["mount", "nobrowse", "-mountPoint", path, &volume.device],
            deadline,
            mark,
        )?;
        if !mount_state(volume, path)? {
            return Err("RAM volume did not mount at the requested path".into());
        }
        Ok(())
    }

    fn observe_unused_volume(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
    ) -> Result<(), String> {
        let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
        require_ram_image(
            &volume.raw,
            &[&volume.container, &volume.device],
            &images(&inventory)?,
        )?;
        require_unused_volume(volume, mount_path(path)?, deadline)
    }

    fn release_volume(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<bool, String> {
        let path = mount_path(path)?;
        if !whole_disk(&volume.raw) {
            return Err("invalid raw disk identifier".into());
        }
        let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
        let images = images(&inventory)?;
        let raw = volume.raw.as_str();
        let devices = [raw, volume.container.as_str(), volume.device.as_str()];
        // Reuse the initial inventory before detach only with fresh APFS
        // UUID, physical store, volume and mount checks. If the raw image is
        // missing, require absence from the mount and disk inventories too.
        if !image_has(&images, raw) {
            return timed("absent", || {
                Ok(!mount_table(path, Some(&volume.device))? && absent_given(&devices, &images)?)
            });
        }

        require_ram_image(raw, &devices[1..], &images)?;
        require_unused_volume(volume, path, deadline)?;
        timed("detach", || {
            mutate(HDIUTIL, &["detach", &format!("/dev/{raw}")], deadline, mark)
        })?;
        let absent = timed("absent", || {
            Ok::<_, String>(
                !mount_table(path, Some(&volume.device))? && observed_absent(&devices, deadline)?,
            )
        })?;
        if !absent {
            return Err("RAM mount or device still present after detach".into());
        }
        Ok(true)
    }

    fn detach_raw(
        &self,
        raw: &str,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<(), String> {
        if !whole_disk(raw) {
            return Err("invalid raw disk identifier".into());
        }
        let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
        let images = images(&inventory)?;
        if !image_has(&images, raw) && timed("absent", || absent_given(&[raw], &images))? {
            return Ok(());
        }
        require_ram_image(raw, &[], &images)?;
        require_unused_devices(&[raw], deadline)?;
        // A raw rollback has no APFS UUID to bind it to the first observation.
        // Recheck the backing immediately before authorizing detach.
        check_ram_image(raw, &[], deadline)?;
        timed("detach-raw", || {
            mutate(HDIUTIL, &["detach", &format!("/dev/{raw}")], deadline, mark)
        })?;
        if !timed("absent", || observed_absent(&[raw], deadline))? {
            return Err("raw RAM device still present after detach".into());
        }
        Ok(())
    }

    fn raw_absent(&self, raw: &str, deadline: Deadline) -> Result<bool, String> {
        if !whole_disk(raw) {
            return Err("invalid raw disk identifier".into());
        }
        observed_absent(&[raw], deadline)
    }

    fn raws_absent(&self, raws: &[&str], deadline: Deadline) -> Result<Vec<bool>, String> {
        if !raws.iter().all(|raw| whole_disk(raw)) {
            return Err("invalid raw disk identifier".into());
        }
        let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
        let images = images(&inventory)?;
        let nodes = device_nodes()?;
        Ok(raws
            .iter()
            .map(|raw| devices_absent(&[raw], &images, &nodes))
            .collect())
    }

    fn named_volume(
        &self,
        raw: &str,
        name: &str,
        deadline: Deadline,
    ) -> Result<Option<Volume>, String> {
        if !whole_disk(raw) {
            return Err("invalid raw disk identifier".into());
        }
        let containers = plist(DISKUTIL, &["apfs", "list", "-plist"], deadline)?;
        named_volume(&containers, raw, name)
    }

    fn no_unclaimed_ram_image(
        &self,
        live_raws: &HashSet<String>,
        deadline: Deadline,
    ) -> Result<bool, String> {
        let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
        Ok(ram_images_claimed(&images(&inventory)?, live_raws))
    }
}

fn invoke(
    program: &str,
    args: &[&str],
    operation: Operation,
    deadline: Deadline,
) -> Result<Output, DiskCommandError> {
    #[cfg(test)]
    if let Some(output) = tests::command(program, args) {
        return output.map_err(DiskCommandError::Unconfirmed);
    }
    let name = program.rsplit('/').next().unwrap_or(program);
    let subcommand = match args {
        ["apfs", operation, ..] => *operation,
        [operation, ..] if !operation.starts_with('-') => *operation,
        _ => "",
    };
    let separator = if subcommand.is_empty() { "" } else { ":" };
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    timed(
        format_args!("disk-command:{name}{separator}{subcommand}"),
        || disk_command(program, &args, operation, deadline),
    )
}

fn succeeded(program: &str, args: &[&str], output: Output) -> Result<Vec<u8>, String> {
    if !output.status.success() {
        return Err(format!(
            "{program} {}: {}: {}",
            args.first().unwrap_or(&""),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn checked(program: &str, args: &[&str], deadline: Deadline) -> Result<Vec<u8>, String> {
    let output =
        invoke(program, args, Operation::Observe, deadline).map_err(|error| error.to_string())?;
    succeeded(program, args, output)
}

/// Run a command that changes a disk. The mark stays set unless the command
/// certainly did not start or certainly ended.
fn mutate(
    program: &str,
    args: &[&str],
    deadline: Deadline,
    mark: &mut Mutation<'_>,
) -> Result<Vec<u8>, String> {
    mark(true)?;
    match invoke(program, args, Operation::Mutate, deadline) {
        Ok(output) => {
            mark(false)?;
            succeeded(program, args, output)
        }
        Err(error @ DiskCommandError::NotStarted(_)) => {
            mark(false)?;
            Err(error.to_string())
        }
        Err(error @ DiskCommandError::Unconfirmed(_)) => Err(error.to_string()),
    }
}

fn output_text(program: &str, args: &[&str], deadline: Deadline) -> Result<String, String> {
    String::from_utf8(checked(program, args, deadline)?)
        .map_err(|error| format!("{program}: {error}"))
}

fn plist(program: &str, args: &[&str], deadline: Deadline) -> Result<Value, String> {
    decode_plist(program, &checked(program, args, deadline)?)
}

fn decode_plist(program: &str, bytes: &[u8]) -> Result<Value, String> {
    parse_plist(bytes).map_err(|error| format!("{program}: {error}"))
}

fn check_ram_image(raw: &str, siblings: &[&str], deadline: Deadline) -> Result<(), String> {
    if !whole_disk(raw) {
        return Err("invalid raw disk identifier".into());
    }
    let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
    require_ram_image(raw, siblings, &images(&inventory)?)
}

fn verify_volume(volume: &Volume, deadline: Deadline) -> Result<(), String> {
    if !whole_disk(&volume.container) || !disk_identifier(&volume.device) {
        return Err("invalid recorded APFS identifiers".into());
    }
    let containers = plist(
        DISKUTIL,
        &["apfs", "list", "-plist", &volume.container],
        deadline,
    )?;
    same_volume(volume, &volume_for(&containers, &volume.raw, &volume.name)?)
}

/// Whether `volume` is mounted at `path`. A mount there must be the
/// recorded volume, read from the mounted filesystem itself.
fn require_unused_volume(volume: &Volume, path: &str, deadline: Deadline) -> Result<(), String> {
    let devices = [
        volume.raw.as_str(),
        volume.container.as_str(),
        volume.device.as_str(),
    ];
    verify_volume(volume, deadline)?;
    if mount_state(volume, path)? {
        let lsof = invoke(
            LSOF,
            &["-nP", "-F", "p", "+f", "--", path],
            Operation::Observe,
            deadline,
        )
        .map_err(|error| error.to_string())?;
        require_unused(&lsof, path)?;
    } else {
        // There is no mounted filesystem for lsof +f to query. Inspect
        // the image's unmounted block and character devices instead.
        require_unused_devices(&devices, deadline)?;
    }
    Ok(())
}

fn mount_state(volume: &Volume, path: &str) -> Result<bool, String> {
    let mounted = mount_table(path, Some(&volume.device))?;
    if mounted {
        mount_identity(volume, path, &mounted_at(path)?)?;
    }
    Ok(mounted)
}

fn mount_table(path: &str, device: Option<&str>) -> Result<bool, String> {
    mount_observation(&mounts()?, path, device)
}

fn mounts() -> Result<Vec<Mount>, String> {
    #[cfg(test)]
    if let Some(reply) = tests::observed(GETFSSTAT, &[]) {
        return reply.mounts();
    }
    timed(format_args!("observe:{GETFSSTAT}"), darwin::mounts)
}

fn mounted_at(path: &str) -> Result<MountedVolume, String> {
    #[cfg(test)]
    if let Some(reply) = tests::observed(MOUNTED_AT, &[path]) {
        return reply.volume();
    }
    timed(format_args!("observe:{MOUNTED_AT}"), || {
        darwin::mounted_at(Path::new(path))
    })
}

fn device_nodes() -> Result<Vec<String>, String> {
    #[cfg(test)]
    if let Some(reply) = tests::observed(DEVICE_NODES, &[]) {
        return reply.nodes();
    }
    timed(format_args!("observe:{DEVICE_NODES}"), darwin::device_nodes)
}

fn require_unused_devices(devices: &[&str], deadline: Deadline) -> Result<(), String> {
    let nodes: Vec<_> = devices
        .iter()
        .flat_map(|device| [format!("/dev/{device}"), format!("/dev/r{device}")])
        .collect();
    let mut args = vec!["-nP", "-F", "p", "-f", "--"];
    args.extend(nodes.iter().map(String::as_str));
    let output =
        invoke(LSOF, &args, Operation::Observe, deadline).map_err(|error| error.to_string())?;
    require_unused(&output, &nodes.join(", "))
}

fn observed_absent(devices: &[&str], deadline: Deadline) -> Result<bool, String> {
    let inventory = plist(HDIUTIL, &["info", "-plist"], deadline)?;
    absent_given(devices, &images(&inventory)?)
}

/// Absence from `images` (already observed) and from the device nodes now.
fn absent_given(devices: &[&str], images: &[Image<'_>]) -> Result<bool, String> {
    Ok(devices_absent(devices, images, &device_nodes()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        cell::RefCell, collections::VecDeque, os::unix::process::ExitStatusExt, time::Duration,
    };

    const UUID: &str = "77F81120-1F27-449F-B621-A57AA19B3A83";
    const PATH: &str = "/private/tmp/ramdisk-test/mount";

    /// What a command or an in-process observation gives back.
    pub(super) enum Reply {
        Output(Result<Output, String>),
        Mounts(Vec<Mount>),
        Volume(Result<MountedVolume, String>),
        Nodes(Vec<String>),
    }

    impl Reply {
        pub(super) fn mounts(self) -> Result<Vec<Mount>, String> {
            match self {
                Self::Mounts(mounts) => Ok(mounts),
                _ => panic!("expected a mount table"),
            }
        }

        pub(super) fn volume(self) -> Result<MountedVolume, String> {
            match self {
                Self::Volume(volume) => volume,
                _ => panic!("expected a mounted volume"),
            }
        }

        pub(super) fn nodes(self) -> Result<Vec<String>, String> {
            match self {
                Self::Nodes(nodes) => Ok(nodes),
                _ => panic!("expected device nodes"),
            }
        }
    }

    struct CommandStep {
        program: &'static str,
        args: Vec<&'static str>,
        result: Reply,
    }

    thread_local! {
        static COMMANDS: RefCell<Option<VecDeque<CommandStep>>> = const { RefCell::new(None) };
    }

    /// The next expected step, when a test set them.
    pub(super) fn observed(program: &str, args: &[&str]) -> Option<Reply> {
        COMMANDS.with_borrow_mut(|commands| {
            let step = commands
                .as_mut()?
                .pop_front()
                .unwrap_or_else(|| panic!("unexpected disk observation {program} {args:?}"));
            assert_eq!(step.program, program);
            assert_eq!(args, step.args);
            Some(step.result)
        })
    }

    pub(super) fn command(program: &str, args: &[&str]) -> Option<Result<Output, String>> {
        observed(program, args).map(|reply| match reply {
            Reply::Output(output) => output,
            _ => panic!("expected command output for {program}"),
        })
    }

    fn with_commands<T>(steps: Vec<CommandStep>, run: impl FnOnce() -> T) -> T {
        COMMANDS.with_borrow_mut(|commands| {
            assert!(commands.replace(steps.into()).is_none());
        });
        let result = run();
        COMMANDS.with_borrow_mut(|commands| {
            assert!(
                commands.take().unwrap().is_empty(),
                "unconsumed disk commands"
            );
        });
        result
    }

    fn step(
        program: &'static str,
        args: &[&'static str],
        code: i32,
        stdout: &str,
        stderr: &str,
    ) -> CommandStep {
        CommandStep {
            program,
            args: args.to_vec(),
            result: Reply::Output(Ok(Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: stdout.as_bytes().to_vec(),
                stderr: stderr.as_bytes().to_vec(),
            })),
        }
    }

    /// A command that prints `data` as an XML plist.
    fn plist_steps(program: &'static str, args: &[&'static str], data: Value) -> [CommandStep; 1] {
        let value: plist::Value = serde_json::from_value(data).unwrap();
        let mut xml = Vec::new();
        value.to_writer_xml(&mut xml).unwrap();
        [step(
            program,
            args,
            0,
            std::str::from_utf8(&xml).unwrap(),
            "",
        )]
    }

    fn entry(from: &str, on: &str) -> Mount {
        Mount {
            from: from.into(),
            on: on.into(),
            fstype: "apfs".into(),
        }
    }

    /// The mount table: the root, and the RAM volume at PATH when `mounted`.
    fn mount_table_step(mounted: bool) -> CommandStep {
        let mut mounts = vec![entry("/dev/disk2s1", "/")];
        if mounted {
            mounts.push(entry("/dev/disk20s1", PATH));
        }
        CommandStep {
            program: GETFSSTAT,
            args: Vec::new(),
            result: Reply::Mounts(mounts),
        }
    }

    /// The filesystem at PATH, whose volume has `uuid`.
    fn mounted_volume_step(uuid: &str) -> CommandStep {
        CommandStep {
            program: MOUNTED_AT,
            args: vec![PATH],
            result: Reply::Volume(Ok(MountedVolume {
                mount: entry("/dev/disk20s1", PATH),
                uuid: uuid.into(),
                name: "test-run".into(),
            })),
        }
    }

    fn device_nodes_step(disks: &[&str]) -> CommandStep {
        let mut nodes = vec!["null".to_owned(), "disk0".to_owned(), "rdisk0".to_owned()];
        nodes.extend(disks.iter().map(|disk| (*disk).to_owned()));
        CommandStep {
            program: DEVICE_NODES,
            args: Vec::new(),
            result: Reply::Nodes(nodes),
        }
    }

    fn volume() -> Volume {
        Volume {
            raw: "disk19".into(),
            container: "disk20".into(),
            device: "disk20s1".into(),
            uuid: UUID.into(),
            name: "test-run".into(),
        }
    }

    /// What a release observes before it may detach: the image backing,
    /// the APFS identity, the mount table and, when mounted, the mounted
    /// volume's own UUID.
    fn detach_steps(image: &str, mounted: bool) -> Vec<CommandStep> {
        let mut commands = Vec::new();
        commands.extend(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({
                "images": [{
                    "image-path": image,
                    "system-entities": [
                        {"dev-entry": "/dev/disk19"},
                        {"dev-entry": "/dev/disk20"},
                        {"dev-entry": "/dev/disk20s1"}
                    ]
                }]
            }),
        ));
        if !image.starts_with("ram:") {
            return commands;
        }
        commands.extend(plist_steps(
            DISKUTIL, &["apfs", "list", "-plist", "disk20"],
            json!({"Containers": [{
                "ContainerReference": "disk20",
                "PhysicalStores": [{"DeviceIdentifier": "disk19"}],
                "Volumes": [{"DeviceIdentifier": "disk20s1", "Name": "test-run", "APFSVolumeUUID": UUID}]
            }]}),
        ));
        commands.push(mount_table_step(mounted));
        if mounted {
            commands.push(mounted_volume_step(UUID));
        }
        commands
    }

    fn completed_detach(steps: &mut Vec<CommandStep>, remaining: &[&str]) {
        steps.push(step(HDIUTIL, &["detach", "/dev/disk19"], 0, "", ""));
        steps.push(mount_table_step(false));
        steps.extend(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": []}),
        ));
        steps.push(device_nodes_step(remaining));
    }

    fn detach() -> Result<bool, String> {
        observed_detach().0
    }

    type Marker = (bool, Option<(&'static str, Option<&'static str>)>);

    fn observed_detach() -> (Result<bool, String>, Vec<Marker>) {
        let mut markers = Vec::new();
        let result = MacDisk.release_volume(
            &volume(),
            Path::new(PATH),
            Deadline::after(Duration::from_secs(1)),
            &mut |pending| {
                let next = COMMANDS.with_borrow(|steps| {
                    let step = steps.as_ref()?.front()?;
                    Some((step.program, step.args.first().copied()))
                });
                markers.push((pending, next));
                Ok(())
            },
        );
        (result, markers)
    }

    #[test]
    fn release_reuses_the_image_inventory_when_the_raw_device_is_gone() {
        for (remaining, released) in [(["disk2"], true), (["disk20"], false)] {
            let root = tempfile::tempdir().unwrap();
            let options = crate::test_ramdisk::Options::for_test("test", "release", 256, &[]);
            let (dir, mut state) =
                super::super::store::reserve(root.path(), &options, "boot".into()).unwrap();
            state
                .update(&dir, |state| {
                    state.disk = super::super::store::Disk::Volume(volume())
                })
                .unwrap();
            let mut steps = Vec::from(plist_steps(
                HDIUTIL,
                &["info", "-plist"],
                json!({"images": []}),
            ));
            steps.push(mount_table_step(false));
            steps.push(device_nodes_step(&remaining));
            with_commands(steps, || {
                assert_eq!(
                    super::super::lifecycle::release(
                        &dir,
                        &mut state,
                        &HashSet::new(),
                        &MacDisk,
                        Deadline::after(Duration::from_secs(1)),
                    ),
                    Ok(if released {
                        super::super::lifecycle::Release::Done
                    } else {
                        super::super::lifecycle::Release::Kept(
                            "its RAM device or a device derived from it is still present",
                        )
                    }),
                );
            });
            assert_eq!(dir.exists(), !released);
        }
    }

    #[test]
    fn detaches_a_confirmed_unused_mount_and_checks_that_every_device_disappears() {
        let mut steps = detach_steps("ram://2097152", true);
        steps.push(step(LSOF, &["-nP", "-F", "p", "+f", "--", PATH], 1, "", ""));
        completed_detach(&mut steps, &["disk2", "disk2s1"]);
        let (result, markers) = with_commands(steps, observed_detach);
        assert_eq!(result, Ok(true));
        assert_eq!(
            markers,
            [
                (true, Some((HDIUTIL, Some("detach")))),
                (false, Some((GETFSSTAT, None)))
            ]
        );
    }

    #[test]
    fn refuses_to_detach_a_reused_device_with_a_different_volume_uuid() {
        let mut steps = detach_steps("ram://2097152", true);
        steps.truncate(2); // Check image backing and APFS identity only.
        let mut recorded = volume();
        recorded.uuid = "00000000-0000-0000-0000-000000000001".into();
        with_commands(steps, || {
            assert!(
                MacDisk
                    .release_volume(
                        &recorded,
                        Path::new(PATH),
                        Deadline::after(Duration::from_secs(1)),
                        &mut |_| panic!("an unverified device cannot be detached")
                    )
                    .is_err()
            );
        });
    }

    #[test]
    fn refuses_to_detach_when_the_mounted_filesystem_is_another_volume() {
        let mut steps = detach_steps("ram://2097152", true);
        steps.pop();
        steps.push(mounted_volume_step("00000000-0000-0000-0000-000000000001"));
        with_commands(steps, || {
            let error = MacDisk
                .release_volume(
                    &volume(),
                    Path::new(PATH),
                    Deadline::after(Duration::from_secs(1)),
                    &mut |_| panic!("another volume at the mount point cannot be detached"),
                )
                .unwrap_err();
            assert!(error.contains("mount identity"), "{error}");
        });
    }

    fn mount_steps(after: CommandStep) -> Vec<CommandStep> {
        vec![
            mount_table_step(false),
            step(
                DISKUTIL,
                &["mount", "nobrowse", "-mountPoint", PATH, "disk20s1"],
                0,
                "",
                "",
            ),
            mount_table_step(true),
            after,
        ]
    }

    fn mount() -> (Result<(), String>, Vec<bool>) {
        let mut marks = Vec::new();
        let result = MacDisk.mount(
            &volume(),
            Path::new(PATH),
            Deadline::after(Duration::from_secs(1)),
            &mut |pending| {
                marks.push(pending);
                Ok(())
            },
        );
        (result, marks)
    }

    #[test]
    fn mounts_the_volume_just_created_and_confirms_its_uuid_at_the_mount_point() {
        let (result, marks) = with_commands(mount_steps(mounted_volume_step(UUID)), mount);
        assert_eq!(result, Ok(()));
        assert_eq!(marks, [true, false]);
    }

    #[test]
    fn a_mount_that_shows_another_volume_fails_the_preparation() {
        let other = mounted_volume_step("00000000-0000-0000-0000-000000000001");
        let (result, _) = with_commands(mount_steps(other), mount);
        let error = result.unwrap_err();
        assert!(error.contains("mount identity"), "{error}");
        // What was found there, so a person can tell which volume it was.
        assert!(error.contains("/dev/disk20s1"), "{error}");
        assert!(
            error.contains("00000000-0000-0000-0000-000000000001"),
            "{error}"
        );
    }

    #[test]
    fn does_not_mount_a_device_that_is_already_mounted_elsewhere() {
        let steps = vec![CommandStep {
            program: GETFSSTAT,
            args: Vec::new(),
            result: Reply::Mounts(vec![
                entry("/dev/disk2s1", "/"),
                entry("/dev/disk20s1", "/Volumes/test-run"),
            ]),
        }];
        let (result, marks) = with_commands(steps, mount);
        assert!(result.is_err());
        assert!(marks.is_empty());
    }

    const CREATED: &str = concat!(
        "Creating container with disk19\n",
        "Started APFS operation on disk19\n",
        "Created new APFS Container disk20\n",
        "Disk from APFS operation: disk20\n",
        "Finished APFS operation on disk19\n",
    );

    fn container_steps(store: &'static str, volumes: Value) -> [CommandStep; 1] {
        plist_steps(
            DISKUTIL,
            &["apfs", "list", "-plist", "disk20"],
            json!({"Containers": [{
                "ContainerReference": "disk20",
                "PhysicalStores": [{"DeviceIdentifier": store}],
                "Volumes": volumes
            }]}),
        )
    }

    fn create_steps(store: &'static str) -> Vec<CommandStep> {
        let mut steps = Vec::from(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": [{"image-path": "ram://524288",
                "system-entities": [{"dev-entry": "/dev/disk19"}]}]}),
        ));
        steps.push(step(
            DISKUTIL,
            &["apfs", "createContainer", "disk19"],
            0,
            CREATED,
            "",
        ));
        steps.extend(container_steps(store, json!([])));
        steps
    }

    fn create() -> (Result<Volume, String>, Vec<bool>) {
        let mut marks = Vec::new();
        let result = MacDisk.create_volume(
            "disk19",
            "test-run",
            Deadline::after(Duration::from_secs(1)),
            &mut |pending| {
                marks.push(pending);
                Ok(())
            },
        );
        (result, marks)
    }

    #[test]
    fn creates_the_volume_in_the_container_that_create_container_reported() {
        let mut steps = create_steps("disk19");
        steps.push(step(
            DISKUTIL,
            &[
                "apfs",
                "addVolume",
                "disk20",
                "APFS",
                "test-run",
                "-nomount",
            ],
            0,
            "",
            "",
        ));
        steps.extend(container_steps(
            "disk19",
            json!([{"DeviceIdentifier": "disk20s1", "Name": "test-run", "APFSVolumeUUID": UUID}]),
        ));
        let (result, marks) = with_commands(steps, create);
        assert_eq!(result, Ok(volume()));
        assert_eq!(marks, [true, false, true, false]);
    }

    #[test]
    fn adds_no_volume_to_a_reported_container_on_another_store() {
        let (result, marks) = with_commands(create_steps("disk7"), create);
        assert!(result.unwrap_err().contains("is absent"));
        assert_eq!(marks, [true, false], "only createContainer ran");
    }

    #[test]
    fn answers_absence_for_several_raw_devices_from_one_observation() {
        let mut steps = Vec::from(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": [{"image-path": "ram://524288",
                "system-entities": [{"dev-entry": "/dev/disk21"}]}]}),
        ));
        steps.push(device_nodes_step(&["disk19s1"]));
        let absent = with_commands(steps, || {
            MacDisk.raws_absent(
                &["disk19", "disk20", "disk21"],
                Deadline::after(Duration::from_secs(1)),
            )
        });
        assert_eq!(absent, Ok(vec![false, true, false]));
    }

    #[test]
    fn raw_rollback_only_detaches_an_unused_bare_ram_image() {
        let deadline = Deadline::after(Duration::from_secs(2));
        let mut commands = plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": [{"image-path": "ram://2097152",
                "system-entities": [{"dev-entry": "/dev/disk19"}]}]}),
        )
        .into_iter()
        .collect::<Vec<_>>();
        commands.push(step(
            LSOF,
            &["-nP", "-F", "p", "-f", "--", "/dev/disk19", "/dev/rdisk19"],
            1,
            "",
            "",
        ));
        commands.extend(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": [{"image-path": "ram://2097152",
                "system-entities": [{"dev-entry": "/dev/disk19"}]}]}),
        ));
        commands.push(step(HDIUTIL, &["detach", "/dev/disk19"], 0, "", ""));
        commands.extend(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            json!({"images": []}),
        ));
        commands.push(device_nodes_step(&[]));
        let mut marks = Vec::new();
        with_commands(commands, || {
            MacDisk
                .detach_raw("disk19", deadline, &mut |pending| {
                    marks.push(pending);
                    Ok(())
                })
                .unwrap()
        });
        assert_eq!(marks, [true, false]);

        let mut related = detach_steps("ram://2097152", false);
        related.truncate(1);
        with_commands(related, || {
            assert!(
                MacDisk
                    .detach_raw("disk19", deadline, &mut |_| {
                        panic!("a RAM image with related devices must not be mutated")
                    })
                    .unwrap_err()
                    .contains("ownership uncertain")
            );
        });
    }

    #[test]
    fn raw_rollback_refuses_a_disk_reused_after_the_initial_observation() {
        let inventory = |path| {
            json!({"images": [{"image-path": path,
            "system-entities": [{"dev-entry": "/dev/disk19"}]}]})
        };
        let mut commands = Vec::from(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            inventory("ram://2097152"),
        ));
        commands.push(step(
            LSOF,
            &["-nP", "-F", "p", "-f", "--", "/dev/disk19", "/dev/rdisk19"],
            1,
            "",
            "",
        ));
        commands.extend(plist_steps(
            HDIUTIL,
            &["info", "-plist"],
            inventory("/private/tmp/reused.dmg"),
        ));
        with_commands(commands, || {
            let error = MacDisk
                .detach_raw(
                    "disk19",
                    Deadline::after(Duration::from_secs(1)),
                    &mut |_| panic!("a reused disk cannot be detached"),
                )
                .unwrap_err();
            assert!(error.contains("ownership uncertain"), "{error}");
        });
    }

    #[test]
    fn raw_rollback_accepts_an_already_gone_image_but_retains_a_reused_disk() {
        for (disks, absent) in [(["disk1"], true), (["disk19s1"], false)] {
            let mut steps = Vec::from(plist_steps(
                HDIUTIL,
                &["info", "-plist"],
                json!({"images": []}),
            ));
            steps.push(device_nodes_step(&disks));
            with_commands(steps, || {
                let result = MacDisk.detach_raw(
                    "disk19",
                    Deadline::after(Duration::from_secs(1)),
                    &mut |_| panic!("a raw device without a matching image cannot be detached"),
                );
                assert_eq!(result.is_ok(), absent, "{result:?}");
            });
        }
    }

    #[test]
    fn a_lsof_timeout_does_not_publish_an_in_flight_disk_mutation() {
        let mut steps = detach_steps("ram://2097152", true);
        steps.push(CommandStep {
            program: LSOF,
            args: vec!["-nP", "-F", "p", "+f", "--", PATH],
            result: Reply::Output(Err("disk operation timed out".into())),
        });
        let (result, markers) = with_commands(steps, observed_detach);
        assert_eq!(result, Err("disk operation timed out".into()));
        assert!(markers.is_empty());
    }

    #[test]
    fn a_completed_nonzero_detach_clears_the_mutation_marker() {
        let mut steps = detach_steps("ram://2097152", true);
        steps.push(step(LSOF, &["-nP", "-F", "p", "+f", "--", PATH], 1, "", ""));
        steps.push(step(HDIUTIL, &["detach", "/dev/disk19"], 1, "", "busy"));
        let (result, markers) = with_commands(steps, observed_detach);
        assert!(result.unwrap_err().contains("busy"));
        assert_eq!(
            markers,
            [(true, Some((HDIUTIL, Some("detach")))), (false, None)]
        );
    }

    #[test]
    fn attributes_only_ram_images_whose_raw_device_is_in_the_live_reservations() {
        for (known, expected) in [
            (["disk19", "disk21"], true),
            (["disk20", "disk21"], false),
            (["disk19", "disk20"], false),
        ] {
            let steps = plist_steps(
                HDIUTIL,
                &["info", "-plist"],
                json!({
                    "images": [
                        {"image-path": "ram://2097152", "system-entities": [
                            {"dev-entry": "/dev/disk19"},
                            {"dev-entry": "/dev/disk20"}
                        ]},
                        {"image-path": "ram://2097152", "system-entities": [
                            {"dev-entry": "/dev/disk21"}
                        ]},
                        {"image-path": "/private/tmp/unrelated.dmg", "system-entities": [
                            {"dev-entry": "/dev/disk22"}
                        ]}
                    ]
                }),
            );
            let live_raws = known.map(str::to_owned).into_iter().collect();
            let absent = with_commands(steps.into(), || {
                MacDisk.no_unclaimed_ram_image(&live_raws, Deadline::after(Duration::from_secs(1)))
            });
            assert_eq!(absent, Ok(expected));
        }
    }

    #[test]
    fn does_not_detach_when_lsof_reports_open_files_or_a_failed_inspection() {
        for (code, stdout, stderr) in [(0, "p123\n", ""), (1, "", "permission denied\n")] {
            let mut steps = detach_steps("ram://2097152", true);
            steps.push(step(
                LSOF,
                &["-nP", "-F", "p", "+f", "--", PATH],
                code,
                stdout,
                stderr,
            ));
            assert!(
                with_commands(steps, detach)
                    .unwrap_err()
                    .contains("open files")
            );
        }
    }

    #[test]
    fn does_not_detach_a_file_backed_image_even_when_the_raw_device_matches() {
        let steps = detach_steps("/private/tmp/unrelated.dmg", true);
        assert!(
            with_commands(steps, detach)
                .unwrap_err()
                .contains("RAM image ownership uncertain")
        );
    }

    #[test]
    fn checks_unmounted_device_nodes_and_keeps_state_if_a_related_device_remains() {
        let mut steps = detach_steps("ram://2097152", false);
        steps.push(step(
            LSOF,
            &[
                "-nP",
                "-F",
                "p",
                "-f",
                "--",
                "/dev/disk19",
                "/dev/rdisk19",
                "/dev/disk20",
                "/dev/rdisk20",
                "/dev/disk20s1",
                "/dev/rdisk20s1",
            ],
            1,
            "",
            "",
        ));
        completed_detach(&mut steps, &["disk2", "disk20"]);
        assert!(
            with_commands(steps, detach)
                .unwrap_err()
                .contains("still present")
        );
    }
}
