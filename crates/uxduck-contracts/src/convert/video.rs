use uxduck_core::domain::video as core;

use crate::dto::video as dto;

impl From<core::VideoContainer> for dto::VideoContainer {
    fn from(v: core::VideoContainer) -> Self {
        match v {
            core::VideoContainer::Ts => Self::Ts,
            core::VideoContainer::RtpTs => Self::RtpTs,
            core::VideoContainer::Rtp => Self::Rtp,
            core::VideoContainer::RtpH264 => Self::RtpH264,
            core::VideoContainer::RtpH265 => Self::RtpH265,
        }
    }
}

impl From<core::VideoState> for dto::VideoState {
    fn from(v: core::VideoState) -> Self {
        match v {
            core::VideoState::Receiving => Self::Receiving,
            core::VideoState::Stopped => Self::Stopped,
            core::VideoState::Unsupported => Self::Unsupported,
        }
    }
}

impl From<&core::VideoCounters> for dto::VideoCounters {
    fn from(v: &core::VideoCounters) -> Self {
        Self {
            bitrate_bps: v.bitrate_bps,
            datagrams: v.datagrams,
            pictures: v.pictures,
            keyframes: v.keyframes,
            recovery_points: v.recovery_points,
            lost: v.lost,
            damaged: v.damaged,
            pes_length_mismatches: v.pes_length_mismatches,
            pes_length_max_excess: v.pes_length_max_excess,
            nals_dropped: v.nals_dropped,
            klv: v.klv,
            klv_bad: v.klv_bad,
            hold_us: v.hold_us,
            jitter_us: v.jitter_us,
            camera_clock: v.camera_clock.map(|c| match c {
                core::CameraClock::SenderReports => dto::CameraClock::SenderReports,
                core::CameraClock::Klv => dto::CameraClock::Klv,
            }),
            camera_delay_us: v.camera_delay_us,
            camera_delay_signed_us: v.camera_delay_signed_us,
            camera_clock_matches: v.camera_clock_matches.iter().map(Into::into).collect(),
        }
    }
}

impl From<&core::ClockMatch> for dto::ClockMatch {
    fn from(v: &core::ClockMatch) -> Self {
        Self {
            way: match v.way {
                core::ClockWay::Companion => dto::ClockWay::Companion,
                core::ClockWay::Rtsp => dto::ClockWay::Rtsp,
                core::ClockWay::Assumed => dto::ClockWay::Assumed,
            },
            computer_id: v.computer_id,
            offset_us: v.offset_us,
            within_us: v.within_us,
            used: v.used,
            gap: v.gap.map(|gap| match gap {
                core::ClockGap::NotServed => dto::ClockGap::NotServed,
                core::ClockGap::NoReports => dto::ClockGap::NoReports,
                core::ClockGap::NoAnswers => dto::ClockGap::NoAnswers,
                core::ClockGap::OneWay => dto::ClockGap::OneWay,
                core::ClockGap::DatedByPictures => dto::ClockGap::DatedByPictures,
                core::ClockGap::OtherClock => dto::ClockGap::OtherClock,
            }),
        }
    }
}

impl From<&core::VideoTrack> for dto::VideoTrack {
    fn from(v: &core::VideoTrack) -> Self {
        Self {
            number: v.number,
            codec: v.codec.clone(),
            width: v.width,
            height: v.height,
            frame_rate: v.frame_rate,
            playing: v.playing,
        }
    }
}

impl From<&core::VideoSource> for dto::VideoSource {
    fn from(v: &core::VideoSource) -> Self {
        Self {
            disabled: v.is_disabled(),
            recording_requested: v.recording_requested,
            reencoding: v.reencoding.clone(),
            id: v.id.clone(),
            name: v.name.clone(),
            named_by_hand: v.named_by_hand,
            port: v.port,
            sender: v.sender.clone(),
            container: v.container.into(),
            codec: v.codec.clone(),
            width: v.width,
            height: v.height,
            frame_rate: v.frame_rate,
            state: v.state.into(),
            state_detail: v.state_detail.clone(),
            picture_note: v.picture_note.clone(),
            vehicle_id: v.vehicle_id.clone(),
            assigned_by_hand: v.assigned_by_hand,
            vehicle_camera: v.vehicle_camera,
            vehicle_only: v.vehicle_only,
            served_by: v.served_by.clone(),
            record_alone: v.record_alone,
            klv: v.klv,
            url: v.url.as_deref().map(core::redact),
            fallback_urls: v.fallback_urls.iter().map(|u| core::redact(u)).collect(),
            address_names: v.address_names.clone(),
            internet: v.internet.as_ref().map(|i| dto::CameraInternet {
                local_urls: i.local_urls.iter().map(|u| core::redact(u)).collect(),
                low_data_url: i.low_data_url.as_deref().map(core::redact),
            }),
            active_url: v.active_url.as_deref().map(core::redact),
            active_choice: v.active_choice.as_ref().map(|c| dto::AddressChoice {
                reason: c.reason.into(),
                since_us: c.since_us,
                link_id: c.link_id.clone(),
                next_check_us: c.next_check_us,
                standby: c.standby.as_ref().map(|s| dto::AddressStandby {
                    link_id: s.link_id.clone(),
                    ready: s.ready,
                }),
                moved: c.moved.as_ref().map(|m| dto::AddressMove {
                    last_picture_us: m.last_picture_us,
                    decided_us: m.decided_us,
                    play_sent_us: m.play_sent_us,
                    first_picture_us: m.first_picture_us,
                    first_keyframe_us: m.first_keyframe_us,
                    pre_opened: m.pre_opened,
                }),
                ahead: c.ahead.as_ref().map(|a| dto::AddressAhead {
                    link_id: a.link_id.clone(),
                    vehicle_link_id: a.vehicle_link_id.clone(),
                    holds: a.holds.iter().copied().map(Into::into).collect(),
                }),
            }),
            added_by_hand: v.added_by_hand,
            capture: v.capture.as_ref().map(Into::into),
            file: v.file.as_ref().map(Into::into),
            tracks: v.tracks.iter().map(Into::into).collect(),
            audio: v.audio.as_ref().map(|a| dto::VideoAudio {
                name: a.name.clone(),
                recorded: a.recorded,
            }),
            sound: v.sound.as_deref().map(|s| dto::VideoSound {
                state: match s.state {
                    core::VideoSoundState::Available => dto::VideoSoundState::Available,
                    core::VideoSoundState::NoMicrophone => dto::VideoSoundState::NoMicrophone,
                    core::VideoSoundState::Unplugged => dto::VideoSoundState::Unplugged,
                    core::VideoSoundState::Off => dto::VideoSoundState::Off,
                    core::VideoSoundState::Failed => dto::VideoSoundState::Failed,
                    core::VideoSoundState::NoSound => dto::VideoSoundState::NoSound,
                    core::VideoSoundState::Unsupported => dto::VideoSoundState::Unsupported,
                },
                microphone: s.microphone.clone(),
                codec: s.codec.clone(),
                reason: s.reason.clone(),
                companion: s.companion.as_ref().map(|c| dto::VideoSoundCompanion {
                    vehicle_id: c.vehicle_id.clone(),
                    computer_id: c.computer_id.clone(),
                    path: c.path.clone(),
                }),
                needs_packages: s.needs_packages,
                flowing: s.flowing,
                bitrate: s.bitrate,
            }),
            counters: (&v.counters).into(),
            first_seen_us: v.first_seen_us,
            changed_at_us: v.changed_at_us,
            version: v.version,
        }
    }
}

impl From<core::AddressReason> for dto::AddressReason {
    fn from(v: core::AddressReason) -> Self {
        match v {
            core::AddressReason::Preferred => Self::Preferred,
            core::AddressReason::NoPictures => Self::NoPictures,
            core::AddressReason::ConnectionFailed => Self::ConnectionFailed,
            core::AddressReason::FollowedVehicle => Self::FollowedVehicle,
            core::AddressReason::ReturnedWithVehicle => Self::ReturnedWithVehicle,
            core::AddressReason::Stalled => Self::Stalled,
            core::AddressReason::AheadOfVehicle => Self::AheadOfVehicle,
        }
    }
}

impl From<core::RecordPolicy> for dto::RecordPolicy {
    fn from(v: core::RecordPolicy) -> Self {
        match v {
            core::RecordPolicy::ByHand => Self::ByHand,
            core::RecordPolicy::WhileArmed => Self::WhileArmed,
            core::RecordPolicy::Always => Self::Always,
        }
    }
}

impl From<core::Reencoder> for dto::Reencoder {
    fn from(v: core::Reencoder) -> Self {
        match v {
            core::Reencoder::Automatic => Self::Automatic,
            core::Reencoder::Hardware => Self::Hardware,
            core::Reencoder::Software => Self::Software,
        }
    }
}

impl From<dto::Reencoder> for core::Reencoder {
    fn from(v: dto::Reencoder) -> Self {
        match v {
            dto::Reencoder::Automatic => Self::Automatic,
            dto::Reencoder::Hardware => Self::Hardware,
            dto::Reencoder::Software => Self::Software,
        }
    }
}

impl From<dto::RecordPolicy> for core::RecordPolicy {
    fn from(v: dto::RecordPolicy) -> Self {
        match v {
            dto::RecordPolicy::ByHand => Self::ByHand,
            dto::RecordPolicy::WhileArmed => Self::WhileArmed,
            dto::RecordPolicy::Always => Self::Always,
        }
    }
}

impl From<&core::VideoRecording> for dto::VideoRecording {
    fn from(v: &core::VideoRecording) -> Self {
        Self {
            id: v.id.clone(),
            source_id: v.source_id.clone(),
            vehicle_id: v.vehicle_id.clone(),
            started_at_us: v.started_at_us,
            ended_at_us: v.ended_at_us,
            duration_us: v.duration_us,
            bytes: v.bytes,
            codec: v.codec.clone(),
            width: v.width,
            height: v.height,
            state: match v.state {
                core::RecordingState::Recording => dto::RecordingState::Recording,
                core::RecordingState::Done => dto::RecordingState::Done,
                core::RecordingState::Recovered => dto::RecordingState::Recovered,
                core::RecordingState::Failed => dto::RecordingState::Failed,
            },
            detail: v.detail.clone(),
            capture: v.capture.as_ref().map(Into::into),
            file: v.file.as_ref().map(Into::into),
            camera_receipt_id: v.camera_receipt_id.clone(),
            sound: v.sound,
            file_name: v.file_name.clone(),
            flight_id: v.flight_id.clone(),
            alignment: v.alignment.as_ref().map(|a| dto::VideoAlignment {
                by: a.by.into(),
                own_start_us: a.own_start_us,
            }),
            packed: v.packed.as_ref().map(|p| dto::PackedVideo {
                path: p.path.clone(),
                place: crate::dto::flight::place_of(&p.path),
            }),
            on_vehicle: v.on_vehicle.as_ref().map(|o| dto::RecordedOnVehicle {
                computer_id: o.computer_id.clone(),
                camera: o.camera.clone(),
                recording: o.recording.clone(),
            }),
            trigger: match v.trigger {
                core::RecordingTrigger::ByHand => dto::RecordingTrigger::ByHand,
                core::RecordingTrigger::Armed => dto::RecordingTrigger::Armed,
                core::RecordingTrigger::Always => dto::RecordingTrigger::Always,
            },
            version: v.version,
        }
    }
}

impl From<&core::VideoPhoto> for dto::VideoPhoto {
    fn from(v: &core::VideoPhoto) -> Self {
        Self {
            id: v.id.clone(),
            source_id: v.source_id.clone(),
            vehicle_id: v.vehicle_id.clone(),
            taken_at_us: v.taken_at_us,
            file_name: v.file_name.clone(),
            bytes: v.bytes,
            width: v.width,
            height: v.height,
            latitude_deg: v.latitude_deg,
            longitude_deg: v.longitude_deg,
            altitude_m: v.altitude_m,
            heading_deg: v.heading_deg,
            camera_receipt_id: v.camera_receipt_id.clone(),
            version: v.version,
        }
    }
}

impl From<&core::CaptureInput> for dto::CaptureInput {
    fn from(v: &core::CaptureInput) -> Self {
        Self {
            device_id: v.device_id.clone(),
            name: v.name.clone(),
            enabled: v.enabled,
            standard: match v.standard {
                core::CaptureStandard::Auto => dto::CaptureStandard::Auto,
                core::CaptureStandard::Pal => dto::CaptureStandard::Pal,
                core::CaptureStandard::Ntsc => dto::CaptureStandard::Ntsc,
            },
            width: v.width,
            height: v.height,
            frame_rate: v.frame_rate,
            deinterlace: v.deinterlace,
            record_sound: v.record_sound,
            sound_input: v.sound_input.as_ref().map(|s| dto::SoundInput {
                device_id: s.device_id.clone(),
                name: s.name.clone(),
            }),
            no_sound: v.no_sound,
        }
    }
}
impl From<dto::CaptureInput> for core::CaptureInput {
    fn from(v: dto::CaptureInput) -> Self {
        Self {
            device_id: v.device_id,
            name: v.name,
            enabled: v.enabled,
            standard: match v.standard {
                dto::CaptureStandard::Auto => core::CaptureStandard::Auto,
                dto::CaptureStandard::Pal => core::CaptureStandard::Pal,
                dto::CaptureStandard::Ntsc => core::CaptureStandard::Ntsc,
            },
            width: v.width,
            height: v.height,
            frame_rate: v.frame_rate,
            deinterlace: v.deinterlace,
            record_sound: v.record_sound,
            sound_input: v.sound_input.map(|s| core::SoundInput {
                device_id: s.device_id,
                name: s.name,
            }),
            no_sound: v.no_sound,
        }
    }
}

impl From<&core::VideoFileInput> for dto::VideoFileInput {
    fn from(v: &core::VideoFileInput) -> Self {
        Self {
            path: v.path.clone(),
            name: v.name.clone(),
            repeat: v.repeat,
            demo_id: v.demo_id.clone(),
        }
    }
}

impl From<core::AlignedBy> for dto::AlignedBy {
    fn from(by: core::AlignedBy) -> Self {
        match by {
            core::AlignedBy::Klv => Self::Klv,
            core::AlignedBy::Metadata => Self::Metadata,
            core::AlignedBy::VehicleClock => Self::VehicleClock,
            core::AlignedBy::Hand => Self::Hand,
        }
    }
}
