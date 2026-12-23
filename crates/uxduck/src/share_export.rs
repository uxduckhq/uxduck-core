use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use uxduck_contracts::dto::replay::LogArmings;
use uxduck_engine::runtime::{ReplayRead, VideoAt};
use uxduck_engine::share_source::{ShareSource, ShareVideo};
use uxduck_mavlink::{autopilot_log, dataflash, decode, dialect, framing, tlog, ulog};
use uxduck_media::record::Recorder;
use uxduck_media::source::{Output, Source};
use uxduck_media::ts::PACKET_SIZE;

#[derive(Debug)]
pub(crate) struct PreparedShare {
    pub draft: Value,
    pub paths: Vec<PathBuf>,
    _files: tempfile::TempDir,
}

const STAGING: &str =
    "UXDuck could not prepare a private copy. Check the free space on this computer.";
const UNSAFE_VIDEO: &str =
    "This video cannot be cut safely to this flight. Share without video or add a trimmed MP4.";

pub(crate) fn prepare(
    data_dir: &Path,
    source: ShareSource,
    include_video: bool,
    include_ground_log: bool,
    confirmed_armings: Option<LogArmings>,
) -> Result<PreparedShare, String> {
    if !tlog::sane(source.armed_at_us)
        || !tlog::sane(source.ended_at_us)
        || source.ended_at_us <= source.armed_at_us
    {
        return Err("This flight has no reliable start and end time.".into());
    }
    if include_video && source.videos.is_empty() {
        return Err(
            "No local video covers this flight. Add a video or turn off Include video.".into(),
        );
    }
    if source.flight_id.is_empty()
        || !source
            .flight_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || !safe_label(&source.name)
        || !safe_label(&source.vehicle_name)
    {
        return Err(
            "Check the flight and vehicle names for private information before sharing.".into(),
        );
    }
    let mut directory = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        directory.permissions(fs::Permissions::from_mode(0o700));
    }
    let files = directory
        .prefix("share-")
        .tempdir_in(data_dir)
        .map_err(|_| STAGING)?;
    let log = match &source.log {
        ReplayRead::File { path } => native_log(
            data_dir,
            files.path(),
            &source,
            Path::new(path),
            include_ground_log,
            confirmed_armings,
        )?,
        ReplayRead::Link { .. } | ReplayRead::Merged { .. } => {
            telemetry(data_dir, files.path(), &source)?
        }
        _ => return Err("This log cannot be shared from this computer.".into()),
    };
    let mut prepared = vec![log];
    if include_video {
        for (index, video) in source.videos.iter().enumerate() {
            let path = files.path().join(format!("video-{}.mp4", index + 1));
            prepared.push(clip_video(data_dir, &source, video, path)?);
        }
    }
    let (paths, entries): (Vec<_>, Vec<_>) = prepared.into_iter().unzip();
    Ok(PreparedShare {
        draft: json!({
            "flightId": Value::String(source.flight_id),
            "name": Value::String(source.name),
            "vehicleName": Value::String(source.vehicle_name),
            "armedAtUs": source.armed_at_us,
            "endedAtUs": source.ended_at_us,
            "simulated": source.simulated,
            "files": entries,
        }),
        paths,
        _files: files,
    })
}

fn safe_label(label: &str) -> bool {
    !label.trim().is_empty()
        && !label.contains(['/', '\\', '@'])
        && !label.chars().any(char::is_control)
        && uxduck_engine::feedback::scrub_text(label) == label
}

fn entry(path: PathBuf, started_at_us: u64, duration_us: u64) -> Result<(PathBuf, Value), String> {
    let size = path.metadata().map_err(|_| STAGING)?.len();
    let name = path.file_name().and_then(|s| s.to_str()).ok_or(STAGING)?;
    let kind = path.extension().and_then(|s| s.to_str()).ok_or(STAGING)?;
    let value = json!({
        "kind": kind, "name": name, "size": size,
        "startedAtUs": started_at_us, "durationUs": duration_us
    });
    Ok((path, value))
}

fn telemetry(
    data_dir: &Path,
    dir: &Path,
    source: &ShareSource,
) -> Result<(PathBuf, Value), String> {
    let links = match &source.log {
        ReplayRead::Merged { reads } => reads.as_slice(),
        one => std::slice::from_ref(one),
    };
    if !links.iter().all(|read| {
        matches!(read, ReplayRead::Link { from_us, to_us, .. }
        if (*from_us, *to_us) == (source.armed_at_us, source.ended_at_us))
    }) {
        return Err("This log is not bounded to one flight.".into());
    }
    let bytes = crate::replay::read(&data_dir.join("tlogs"), &source.log)?;
    let path = dir.join("flight.tlog");
    let mut output = BufWriter::new(File::create(&path).map_err(|_| STAGING)?);
    let numeric: BTreeSet<_> = dialect::messages()
        .iter()
        .filter(|m| {
            m.fields().all(|f| {
                f.kind != dialect::Kind::Char
                    && !(f.kind == dialect::Kind::U8 && f.length.is_some())
            })
        })
        .map(dialect::Message::id)
        .collect();
    let (mut first, mut last, mut ours) = (u64::MAX, 0, false);
    for (at, frame) in tlog::records(&bytes) {
        let Some(header) = framing::header(frame) else {
            continue;
        };
        if !numeric.contains(&header.message_id)
            || decode::check(frame) != framing::Check::Valid
            || !(source.armed_at_us..=source.ended_at_us).contains(&at)
        {
            continue;
        }
        tlog::record(&mut output, at, frame).map_err(|_| STAGING)?;
        first = first.min(at);
        last = last.max(at);
        ours |= source.system_id.is_none_or(|id| header.system_id == id);
    }
    if !ours || last <= first {
        return Err("This log has no replayable telemetry for the flight.".into());
    }
    output.flush().map_err(|_| STAGING)?;
    entry(path, first, last - first)
}

fn native_log(
    data_dir: &Path,
    dir: &Path,
    source: &ShareSource,
    original: &Path,
    include_ground_log: bool,
    confirmed_armings: Option<LogArmings>,
) -> Result<(PathBuf, Value), String> {
    const MISSING: &str = "The imported autopilot log is missing or has changed. Import it again.";
    let root = crate::card_logs::dir(data_dir)
        .canonicalize()
        .map_err(|_| MISSING)?;
    let path = original.canonicalize().map_err(|_| MISSING)?;
    if path.parent().and_then(Path::parent) != Some(&root)
        || !original.symlink_metadata().is_ok_and(|m| m.is_file())
    {
        return Err(MISSING.into());
    }
    let bytes = crate::replay::read(&data_dir.join("tlogs"), &source.log).map_err(|_| MISSING)?;
    let ext = path.extension().ok_or(MISSING)?;
    let kind = if ext.eq_ignore_ascii_case("bin") && dataflash::is_dataflash(&bytes) {
        "bin"
    } else if ext.eq_ignore_ascii_case("ulg") && ulog::is_ulog(&bytes) {
        "ulg"
    } else {
        return Err(MISSING.into());
    };
    if !whole_log(&bytes, kind) {
        return Err(
            "This autopilot log contains unreadable or private data. It cannot be shared safely."
                .into(),
        );
    }
    let span = autopilot_log::span(&bytes).map_err(|_| MISSING)?;
    let selected = if span.armings.is_empty() {
        span.from_us == source.armed_at_us && span.to_us == source.ended_at_us
    } else {
        span.armings.iter().any(|arming| {
            arming.from_us == source.armed_at_us && arming.to_us == source.ended_at_us
        })
    };
    if !span.gps_time
        || !tlog::sane(span.from_us)
        || !tlog::sane(span.to_us)
        || Some(span.system_id) != source.system_id
        || span.from_us > source.armed_at_us
        || span.to_us < source.ended_at_us
        || !selected
    {
        return Err(MISSING.into());
    }
    let armings = crate::card_logs::log_armings(&span.armings);
    if armings.total == 0 && (!include_ground_log || confirmed_armings != Some(armings)) {
        return Err("No arming was recorded. Reopen Share flight and confirm that you want to share the entire log.".into());
    }
    if armings.total > 1 && (!include_ground_log || confirmed_armings != Some(armings)) {
        return Err(format!(
            "This log contains more than one arming. Reopen Share flight and confirm that you want to share all {} armings.",
            armings.total
        ));
    }
    if confirmed_armings.is_some_and(|confirmed| confirmed != armings) {
        return Err(MISSING.into());
    }
    if !include_ground_log && (span.from_us < source.armed_at_us || span.to_us > source.ended_at_us)
    {
        return Err("Confirm that you want to share the original autopilot log, including its time on the ground.".into());
    }
    let path = dir.join(format!("flight.{kind}"));
    fs::write(&path, bytes).map_err(|_| STAGING)?;
    entry(path, span.from_us, span.to_us - span.from_us)
}

fn whole_log(bytes: &[u8], kind: &str) -> bool {
    if kind == "bin" {
        const FMT_LEN: usize = 89;
        const MSG_TEXT: usize = 64;
        let mut lengths = [0_u8; 256];
        let mut types = [None; 256];
        let mut rest = bytes;
        while let [0xa3, 0x95, id, ..] = rest {
            let length = if dataflash::is_dataflash(rest) {
                let Some(fmt) = rest.get(..FMT_LEN) else {
                    return false;
                };
                let key = usize::from(fmt[3]);
                if fmt[4] < 3 {
                    return false;
                }
                lengths[key] = fmt[4];
                types[key] = Some(&fmt[5..9]);
                fmt.len()
            } else {
                usize::from(lengths[usize::from(*id)])
            };
            if length == 0
                || length > rest.len()
                || types[usize::from(*id)] == Some(b"FILE")
                || (types[usize::from(*id)] == Some(b"MSG\0")
                    && (length < MSG_TEXT || private_text(&rest[length - MSG_TEXT..length])))
            {
                return false;
            }
            rest = &rest[length..];
        }
        rest.is_empty()
    } else {
        let Some(mut rest) = bytes.get(16..) else {
            return false;
        };
        while let [lo, hi, tag, ..] = rest {
            let length = usize::from(u16::from_le_bytes([*lo, *hi])) + 3;
            if !b"BFIMPQARDLCSO".contains(tag) || length > rest.len() {
                return false;
            }
            let text_at = match tag {
                b'L' => Some(3 + 1 + 8),
                b'C' => Some(3 + 1 + 2 + 8),
                _ => None,
            };
            if text_at.is_some_and(|at| rest.get(at..length).is_none_or(private_text)) {
                return false;
            }
            rest = &rest[length..];
        }
        rest.is_empty()
    }
}

fn private_text(bytes: &[u8]) -> bool {
    bytes.split(u8::is_ascii_control).any(|part| {
        let text = String::from_utf8_lossy(part);
        text.contains("://")
            || text.contains(['\\', '@'])
            || text.starts_with('/')
            || text.contains(" /")
            || uxduck_engine::feedback::scrub_text(&text) != text
    })
}

fn clip_video(
    data_dir: &Path,
    source: &ShareSource,
    video: &ShareVideo,
    output: PathBuf,
) -> Result<(PathBuf, Value), String> {
    let original = match &video.from {
        VideoAt::Media { file } if !file.contains(['/', '\\', ':']) => {
            crate::paths::media_dir(data_dir).join(file)
        }
        VideoAt::Added { path } if Path::new(path).is_absolute() => PathBuf::from(path),
        _ => return Err(UNSAFE_VIDEO.into()),
    };
    let ext = original.extension().ok_or(UNSAFE_VIDEO)?;
    if !["ts", "mp4", "m4v", "mov"]
        .iter()
        .any(|kind| ext.eq_ignore_ascii_case(kind))
    {
        return Err(UNSAFE_VIDEO.into());
    }
    let unchanged = || {
        original
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == video.bytes)
    };
    if !unchanged() || video.duration_us == 0 || video.bytes == 0 {
        return Err(
            "A video is missing or has changed. Check the recording or share without video.".into(),
        );
    }
    let from = source.armed_at_us.saturating_sub(video.started_at_us);
    let to = source
        .ended_at_us
        .saturating_sub(video.started_at_us)
        .min(video.duration_us);
    if to <= from {
        return Err(
            "A video falls outside this flight. Check its alignment or share without video.".into(),
        );
    }
    let (offset, duration) = if ext.eq_ignore_ascii_case("ts") {
        remux(&original, &output, from, to)?
    } else {
        let ts = output.with_extension("ts");
        transcode(&original, &ts, from, to - from)?;
        let (_, duration) = remux(&ts, &output, 0, to - from)?;
        fs::remove_file(ts).map_err(|_| STAGING)?;
        (from, duration)
    };
    if !unchanged() || offset < from || duration == 0 || offset.saturating_add(duration) > to {
        return Err(UNSAFE_VIDEO.into());
    }
    entry(output, video.started_at_us + offset, duration)
}

fn transcode(input: &Path, output: &Path, from: u64, duration: u64) -> Result<(), String> {
    let mut command = Command::new(crate::video::capture::program()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let status = command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-protocol_whitelist",
            "file",
        ])
        .args(["-f", "mov", "-enable_drefs", "0", "-use_absolute_path", "0"])
        .arg("-ss")
        .arg(format!("{from}us"))
        .arg("-i")
        .arg(input)
        .arg("-t")
        .arg(format!("{duration}us"))
        .args(["-map", "0:v:0", "-map", "0:a:0?"])
        .args(["-map_metadata", "-1", "-map_chapters", "-1"])
        .args([
            "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-bf", "0",
        ])
        .args(["-c:a", "aac", "-f", "mpegts"])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| "The media helper could not start. Reinstall UXDuck.")?;
    if !status.success() {
        return Err(UNSAFE_VIDEO.into());
    }
    Ok(())
}

fn remux(input: &Path, output: &Path, from: u64, to: u64) -> Result<(u64, u64), String> {
    let file = File::open(input).map_err(|_| UNSAFE_VIDEO)?;
    let mut left = file.metadata().map_err(|_| UNSAFE_VIDEO)?.len();
    let mut reader = BufReader::new(file);
    let mut writer = BufWriter::new(File::create(output).map_err(|_| STAGING)?);
    let mut source = Source::new();
    let mut recorder = Recorder::with_sound();
    let (mut first, mut start, mut previous) = (None, None, None);
    let mut block = [0u8; PACKET_SIZE * 7];
    'read: while left > 0 {
        let n = usize::try_from(left.min(block.len() as u64)).map_err(|_| UNSAFE_VIDEO)?;
        reader
            .read_exact(&mut block[..n])
            .map_err(|_| UNSAFE_VIDEO)?;
        left -= n as u64;
        for output in source.push(&block[..n]) {
            let fragment = match output {
                Output::Unit(unit) => {
                    if first.is_none() && unit.start() {
                        first = Some(unit.timestamp_us);
                    }
                    let Some(first) = first else { continue };
                    let at = unit.timestamp_us.checked_sub(first).ok_or(UNSAFE_VIDEO)?;
                    if at >= to {
                        break 'read;
                    }
                    if start.is_none() && (!unit.start() || at < from) {
                        continue;
                    }
                    let step = previous.map_or(0, |prev| at.saturating_sub(prev));
                    if at < from || at.saturating_add(step) > to {
                        break 'read;
                    }
                    previous = Some(at);
                    start.get_or_insert(at);
                    recorder.push(unit)
                }
                Output::Audio(unit) => {
                    let (Some(first), Some(start)) = (first, start) else {
                        continue;
                    };
                    let Some(at) = unit.timestamp_us.checked_sub(first) else {
                        continue;
                    };
                    let length = (u64::from(unit.samples) * 1_000_000)
                        .div_ceil(u64::from(unit.config.sample_rate()));
                    if at < start || at.saturating_add(length) > to {
                        continue;
                    }
                    recorder.push_audio(unit)
                }
                Output::Klv { .. } => continue,
            };
            writer.write_all(&fragment).map_err(|_| STAGING)?;
        }
    }
    writer
        .write_all(&recorder.finish())
        .and_then(|()| writer.flush())
        .map_err(|_| STAGING)?;
    Ok((start.ok_or(UNSAFE_VIDEO)?, recorder.duration_us))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uxduck_mavlink::sim;
    use uxduck_media::mp4;

    const ARMED: u64 = 1_760_000_000_000_000;
    const ENDED: u64 = ARMED + 1_400_000;

    fn link(id: &str) -> ReplayRead {
        ReplayRead::Link {
            link_id: id.into(),
            from_us: ARMED,
            to_us: ENDED,
            start: None,
        }
    }

    fn source() -> ShareSource {
        ShareSource {
            flight_id: "fl1".into(),
            name: "Morning survey".into(),
            vehicle_name: "Alpha".into(),
            system_id: Some(7),
            armed_at_us: ARMED,
            ended_at_us: ENDED,
            simulated: false,
            log: link("radio"),
            videos: Vec::new(),
        }
    }

    fn record(data: &Path, id: &str, frames: &[(u64, Vec<u8>)]) {
        let folder = data.join("tlogs");
        fs::create_dir_all(&folder).unwrap();
        let mut log = File::create(folder.join(format!("{id}-1759999999.tlog"))).unwrap();
        for (at, frame) in frames {
            tlog::record(&mut log, *at, frame).unwrap();
        }
    }

    fn recorded() -> tempfile::TempDir {
        let data = tempfile::tempdir().unwrap();
        record(
            data.path(),
            "radio",
            &[
                (ARMED - 1, sim::heartbeat_frame(7, 1, 0)),
                (ARMED, sim::heartbeat_frame(7, 1, 1)),
                (
                    ARMED + 300_000,
                    sim::setup_signing_frame(7, (1, 1), 2, [9; 32], 1),
                ),
                (ARMED + 400_000, sim::ftp_frame((7, 1), (1, 1), 3, [9; 251])),
                (
                    ARMED + 500_000,
                    sim::status_text_frame(7, 4, 1, "rtsp://user:pass@cam", (0, 0)),
                ),
                (ENDED, sim::heartbeat_frame(7, 1, 5)),
                (ENDED + 1, sim::heartbeat_frame(7, 1, 6)),
            ],
        );
        data
    }

    #[test]
    fn the_draft_names_only_a_private_snapshot_of_merged_in_flight_telemetry() {
        let data = recorded();
        let mut flight = source();
        flight.log = ReplayRead::Merged {
            reads: vec![link("radio"), link("cell")],
        };
        record(
            data.path(),
            "cell",
            &[
                (ARMED, sim::heartbeat_frame(7, 1, 1)),
                (ARMED + 700_000, sim::heartbeat_frame(7, 1, 7)),
            ],
        );
        let prepared = prepare(data.path(), flight, false, true, None).unwrap();
        let path = prepared.paths[0].clone();
        let bytes = fs::read(&path).unwrap();
        let frames = tlog::read(&bytes);
        assert_eq!(
            frames.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
            [ARMED, ARMED + 700_000, ENDED]
        );
        assert_eq!(
            prepared.draft,
            json!({
                "flightId": "fl1", "name": "Morning survey", "vehicleName": "Alpha",
                "armedAtUs": ARMED, "endedAtUs": ENDED, "simulated": false,
                "files": [{"kind":"tlog", "name":"flight.tlog", "size":bytes.len(),
                    "startedAtUs": ARMED, "durationUs": ENDED - ARMED}]
            })
        );
        drop(prepared);
        assert!(!path.exists());
    }

    fn imported(data: &Path, name: &str, bytes: &[u8]) -> ShareSource {
        let dir = crate::card_logs::dir(data).join("Imported-2026-11-22");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        let span = autopilot_log::span(bytes).unwrap();
        ShareSource {
            system_id: Some(span.system_id),
            armed_at_us: span.armings[0].from_us,
            ended_at_us: span.armings[0].to_us,
            log: ReplayRead::File {
                path: path.display().to_string(),
            },
            ..source()
        }
    }

    #[test]
    fn original_single_arming_logs_preserve_native_fields_only_with_ground_consent() {
        let data = tempfile::tempdir().unwrap();
        for (ext, bytes) in [
            ("BIN", dataflash::fixture::flight()),
            ("ulg", ulog::fixture::flight()),
        ] {
            let flight = imported(data.path(), &format!("private.{ext}"), &bytes);
            assert!(
                prepare(data.path(), flight.clone(), false, false, None)
                    .unwrap_err()
                    .contains("ground")
            );
            let exported = prepare(data.path(), flight.clone(), false, true, None).unwrap();
            assert_eq!(fs::read(&exported.paths[0]).unwrap(), bytes);
            let span = autopilot_log::span(&bytes).unwrap();
            assert_eq!(
                exported.draft["files"][0],
                json!({
                    "name": format!("flight.{}", ext.to_lowercase()), "kind": ext.to_lowercase(),
                    "size": bytes.len(), "startedAtUs": span.from_us, "durationUs": span.to_us - span.from_us
                })
            );
            let mut wrong = flight;
            wrong.armed_at_us += 1;
            assert!(prepare(data.path(), wrong, false, true, None).is_err());
        }
    }

    #[test]
    fn ground_consent_never_releases_a_second_arming_even_if_it_is_not_in_the_logbook() {
        let data = tempfile::tempdir().unwrap();
        let mut bytes = dataflash::fixture::flight();
        for (at, event) in [(61_000_000_u64, 10), (70_000_000, 11)] {
            bytes.extend_from_slice(&[0xa3, 0x95, 184]);
            bytes.extend_from_slice(&at.to_le_bytes());
            bytes.push(event);
        }
        assert_eq!(autopilot_log::span(&bytes).unwrap().armings.len(), 2);
        let flight = imported(data.path(), "multi.bin", &bytes);
        for consent in [true, false] {
            assert!(
                prepare(data.path(), flight.clone(), false, consent, None)
                    .unwrap_err()
                    .contains("one arming")
            );
        }
    }

    #[test]
    fn confirming_the_current_armings_shares_the_original_from_either_entry() {
        let data = tempfile::tempdir().unwrap();
        let mut bytes = dataflash::fixture::flight();
        for (at, event) in [(61_000_000_u64, 10), (70_000_000, 11)] {
            bytes.extend_from_slice(&[0xa3, 0x95, 184]);
            bytes.extend_from_slice(&at.to_le_bytes());
            bytes.push(event);
        }
        let span = autopilot_log::span(&bytes).unwrap();
        let counts = LogArmings {
            total: 2,
            with_air_time: 1,
        };
        assert_eq!(crate::card_logs::log_armings(&span.armings), counts);
        let mut selected = imported(data.path(), "multi.bin", &bytes);
        for arming in &span.armings {
            selected.armed_at_us = arming.from_us;
            selected.ended_at_us = arming.to_us;
            let shared = prepare(data.path(), selected.clone(), false, true, Some(counts)).unwrap();
            assert_eq!(fs::read(&shared.paths[0]).unwrap(), bytes);
            assert_eq!(shared.draft["armedAtUs"], arming.from_us);
            assert_eq!(shared.draft["endedAtUs"], arming.to_us);
            assert_eq!(shared.draft["files"][0]["startedAtUs"], span.from_us);
            assert_eq!(
                shared.draft["files"][0]["durationUs"],
                span.to_us - span.from_us
            );
            assert!(shared.draft.get("confirmedArmings").is_none());
        }
        for stale in [
            LogArmings { total: 3, ..counts },
            LogArmings {
                with_air_time: 2,
                ..counts
            },
        ] {
            assert!(prepare(data.path(), selected.clone(), false, true, Some(stale)).is_err());
        }
        assert!(prepare(data.path(), selected.clone(), false, false, Some(counts)).is_err());
        selected.armed_at_us = span.armings[0].from_us;
        assert!(prepare(data.path(), selected, false, true, Some(counts)).is_err());
    }

    #[test]
    fn an_unarmed_log_requires_the_exact_whole_entry_and_explicit_confirmation() {
        let data = tempfile::tempdir().unwrap();
        let mut bytes = dataflash::fixture::flight();
        let arm = bytes
            .windows(3)
            .position(|w| w == [0xa3, 0x95, 184])
            .unwrap();
        bytes.truncate(arm);
        let span = autopilot_log::span(&bytes).unwrap();
        assert!(span.armings.is_empty());
        let dir = crate::card_logs::dir(data.path()).join("Imported-2026-11-22");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bench.bin");
        fs::write(&path, &bytes).unwrap();
        let mut entry = ShareSource {
            system_id: Some(span.system_id),
            armed_at_us: span.from_us,
            ended_at_us: span.to_us,
            log: ReplayRead::File {
                path: path.display().to_string(),
            },
            ..source()
        };
        let counts = Some(LogArmings {
            total: 0,
            with_air_time: 0,
        });
        assert!(prepare(data.path(), entry.clone(), false, true, None).is_err());
        assert!(prepare(data.path(), entry.clone(), false, false, counts).is_err());
        let shared = prepare(data.path(), entry.clone(), false, true, counts).unwrap();
        assert_eq!(fs::read(&shared.paths[0]).unwrap(), bytes);
        entry.ended_at_us -= 1;
        assert!(prepare(data.path(), entry, false, true, counts).is_err());
    }

    #[test]
    fn a_damaged_or_credential_bearing_original_is_not_uploaded() {
        let data = tempfile::tempdir().unwrap();
        let mut bytes = ulog::fixture::flight();
        let source = imported(data.path(), "one.ulg", &bytes);
        let ReplayRead::File { path } = &source.log else {
            unreachable!()
        };
        bytes.extend_from_slice(&ulog::fixture::flight());
        fs::write(path, &bytes).unwrap();
        assert!(prepare(data.path(), source, false, true, None).is_err());
        let mut bytes = dataflash::fixture::flight();
        bytes.extend_from_slice(&[0xa3, 0x95, 60]);
        bytes.extend_from_slice(&60_000_000_u64.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        let mut message = [0; 64];
        message[..16].copy_from_slice(b"rtsp://me:pw@cam");
        bytes.extend_from_slice(&message);
        let source = imported(data.path(), "one.bin", &bytes);
        assert!(
            prepare(data.path(), source, false, true, None)
                .unwrap_err()
                .contains("private")
        );
    }

    #[test]
    fn a_camera_is_cut_inwards_to_the_first_safe_keyframe_and_before_the_next_flight() {
        let data = recorded();
        let media = crate::paths::media_dir(data.path());
        fs::create_dir_all(&media).unwrap();
        let mut ts = crate::video::playback::tests::three_seconds();
        let head = ts.windows(64).position(|w| w == [7; 64]).unwrap();
        let tail = ts.windows(64).rposition(|w| w == [7; 64]).unwrap();
        ts[head..head + 64].fill(66);
        ts[tail..tail + 64].fill(77);
        fs::write(media.join("Alpha.ts"), &ts).unwrap();
        let mut flight = source();
        flight.videos.push(ShareVideo {
            from: VideoAt::Media {
                file: "Alpha.ts".into(),
            },
            started_at_us: ARMED - 330_000,
            duration_us: 3_000_000,
            bytes: ts.len() as u64,
        });
        let prepared = prepare(data.path(), flight, true, false, None).unwrap();
        let file = &prepared.draft["files"][1];
        let mp4 = fs::read(&prepared.paths[1]).unwrap();
        assert_eq!(mp4::complete_length(&mp4), mp4.len());
        assert!(mp4.windows(64).any(|w| w == [7; 64]));
        assert!(!mp4.windows(64).any(|w| w == [66; 64] || w == [77; 64]));
        assert_eq!(file["startedAtUs"], ARMED + 670_000);
        assert!(mp4::duration_us(&mp4) <= ENDED - (ARMED + 670_000));
        assert_eq!(file["durationUs"], mp4::duration_us(&mp4));
    }

    #[test]
    #[ignore = "requires the packaged encoder, run after pnpm capture:build with --include-ignored"]
    fn a_manually_aligned_mp4_is_rebuilt_without_the_outer_footage_or_original_name() {
        let data = recorded();
        let path = data.path().join("private.mp4");
        let video =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../uxduck-media/fixtures/testsrc-h264.mp4");
        let bytes = fs::copy(video, &path).expect("copy the private validation MP4 fixture");
        let mut flight = source();
        flight.videos.push(ShareVideo {
            from: VideoAt::Added {
                path: path.display().to_string(),
            },
            started_at_us: ARMED - 310_000,
            duration_us: 2_000_000,
            bytes,
        });
        let prepared = prepare(data.path(), flight.clone(), true, true, None).unwrap();
        let file = &prepared.draft["files"][1];
        let mp4 = fs::read(&prepared.paths[1]).unwrap();
        assert_eq!(file["kind"], "mp4");
        assert_eq!(file["name"], "video-1.mp4");
        assert!(!prepared.draft.to_string().contains("private"));
        assert_eq!(file["startedAtUs"], ARMED);
        assert_eq!(mp4::complete_length(&mp4), mp4.len());
        assert!((1_200_000..=ENDED - ARMED).contains(&mp4::duration_us(&mp4)));
        assert!(mp4.windows(4).any(|w| w == b"mp4a"));
        flight.videos[0].started_at_us = ARMED + 400_000;
        let later = prepare(data.path(), flight, true, false, None).unwrap();
        assert_eq!(later.draft["files"][1]["startedAtUs"], ARMED + 400_000);
    }

    #[test]
    fn unsafe_paths_and_private_labels_are_not_shared_even_with_consent() {
        let data = recorded();
        let mut flight = source();
        flight.videos.push(ShareVideo {
            from: VideoAt::Media {
                file: "../unrelated.ts".into(),
            },
            started_at_us: ARMED,
            duration_us: ENDED - ARMED,
            bytes: 8,
        });
        assert!(prepare(data.path(), flight.clone(), true, true, None).is_err());
        let just_log = prepare(data.path(), flight.clone(), false, true, None).unwrap();
        assert_eq!(just_log.paths.len(), 1);
        for name in [
            "/tmp/flight",
            "rtsp://me:pass@camera",
            "C:\\private",
            "token=hidden",
        ] {
            flight.name = name.into();
            assert!(prepare(data.path(), flight.clone(), false, true, None).is_err());
        }
        let bytes = dataflash::fixture::flight();
        let mut file = imported(data.path(), "one.bin", &bytes);
        let outside = data.path().join("outside.bin");
        fs::write(&outside, bytes).unwrap();
        file.log = ReplayRead::File {
            path: outside.display().to_string(),
        };
        assert!(prepare(data.path(), file, false, true, None).is_err());
    }
}
