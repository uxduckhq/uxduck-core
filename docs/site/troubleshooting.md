---
title: Troubleshooting
search: Troubleshoot ArduPilot connections, stale telemetry and pre-arm failures
order: 5.5
group: Debug and integrate
summary: Diagnose missing vehicles, stale telemetry, ArduPilot pre-arm failures and missing parameter descriptions.
---

Check the connection first, then how old the values are, then the vehicle's messages. These checks read state without changing flight settings.

## The vehicle is missing

1. Check whether the app is connected to **Browser** or **Computer** in the top-left menu. A browser simulation is separate from the installed UXDuck used by CLI and MCP.
2. Run `uxduck status`, `uxduck ports`, `uxduck rpc call link/list` and `uxduck rpc call vehicle/list`. For a development installation, add `--dev` to each command.
3. Match the link to the sender: serial port and baud rate, UDP destination and listening port, or TCP host and port. Follow [Connect a vehicle](connect-a-vehicle.md). Check `ports` for another program holding the listener.
4. If the link is open but there is no vehicle, check that the autopilot or simulator is sending MAVLink heartbeats to that endpoint. Opening a port alone does not establish a vehicle connection.

## A value has stopped updating

Use the Telemetry value's information button to check its source and unit. In MCP, compare `telemetry_get` with `mavlink_inspect`, `link_list` and the vehicle's `heartbeatAgeMs`.

- An old heartbeat and old sensor messages suggest a connection or sender problem.
- A fresh heartbeat with old sensor messages points to a particular stream or sensor. Check whether that message type is actually arriving before changing stream rates.
- A missing value or a dash means there is no reading. It does not mean zero. Above-terrain altitude needs terrain data. Above-home and sea-level altitude use different reference frames.

Repeat the read while reproducing the symptom, or use [telemetry over time](mcp.md#compare-telemetry-over-time). Check the reported coverage and limits. Recent history starts when UXDuck starts capturing it.

## Arming or a command is refused

Read the command receipt first. UXDuck may have denied permission or reached an approval timeout. Check [Confirmations](confirmations.md).

If the vehicle rejected it, read **Messages** or MCP's `vehicle_messages` for the latest `PreArm` or other explanation. Check that it is recent and belongs to the selected vehicle. Read the relevant parameter's current value and matching firmware description before proposing a change. An accepted receipt still needs telemetry to confirm the result.

For intermittent GPS, EKF, vibration or battery problems, correlate messages with the relevant signals over the same interval. A current green tile alone cannot explain an earlier failure.

## Parameter descriptions are missing

Run `uxduck params definitions list` and follow [Missing descriptions](parameters.md#missing-descriptions). Values and descriptions are separate downloads. The public key that checks the catalogue is built into UXDuck, including a build from source, so you don't need to provide it. Custom firmware needs descriptions from its matching commit.

## Camera video is blank

Run `uxduck video list`. Use `uxduck video probe --port 5600` to inspect the arriving stream, replacing `5600` with its port. `uxduck video probe --help` lists the options. Check its transport and codec against [Camera video](camera-video.md). QGroundControl and UXDuck cannot both listen on the same UDP port on this computer.

## A controller input is missing or shared

Check the active radio model's channel monitor and USB joystick mode, then compare individual inputs in UXDuck's controller setup. [Controllers and radio transmitters](controllers.md) covers Tango 2 CH7/CH8 on macOS, rear E/F button mixes, EdgeTX USB modes and Xbox layouts. Native support requires the app to be connected to **Computer**.

## Show your location on Linux

UXDuck reads a GPS receiver plugged into this computer first, through gpsd. Without one, it asks GeoClue, Linux's location service, where this computer is. The first time, GeoClue asks for your permission through an agent on your desktop. If **Show your location** says this computer has no location service, install GeoClue:

| Distribution                    | Command                                    |
| ------------------------------- | ------------------------------------------ |
| Debian, Ubuntu, Raspberry Pi OS | `sudo apt install geoclue-2.0`             |
| Fedora                          | `sudo dnf install geoclue2 geoclue2-demos` |
| Arch Linux                      | `sudo pacman -S geoclue`                   |

Each package includes GeoClue's agent, which starts when you sign in. GNOME has its own. Sign out and back in, then press **Show your location** again.

GeoClue finds the computer from nearby Wi-Fi networks through an online service. Debian 12, Raspberry Pi OS and Arch use beaconDB. Ubuntu 24.04's GeoClue still asks Mozilla Location Service, which closed in 2024. UXDuck then says it couldn't find where this computer is. To fix this, use beaconDB:

```
sudo mkdir -p /etc/geoclue/conf.d
printf '[wifi]\nurl=https://api.beacondb.net/v1/geolocate\n' | sudo tee /etc/geoclue/conf.d/90-beacondb.conf
sudo systemctl restart geoclue
```

If UXDuck says GeoClue has no agent, the agent hasn't started yet. Sign out and back in. If your desktop doesn't start the programs in `/etc/xdg/autostart`, add `/usr/libexec/geoclue-2.0/demos/agent` (`/usr/lib/geoclue-2.0/demos/agent` on Arch) to its autostart settings. If location is off for UXDuck, allow it when the agent asks, or in your desktop's privacy or location settings.

To use a USB GPS receiver, install gpsd (`sudo apt install gpsd gpsd-clients` on Debian, Ubuntu and Raspberry Pi OS, `sudo dnf install gpsd gpsd-clients` on Fedora, `sudo pacman -S gpsd` on Arch) and plug the receiver in. `gpspipe -w -n 10` should show `TPV` lines. If it lists no device, name the receiver, such as `/dev/ttyACM0`, in `DEVICES` in `/etc/default/gpsd` (`/etc/sysconfig/gpsd` on Fedora) and run `sudo systemctl restart gpsd`. Until the receiver can see the sky, UXDuck says it hasn't found its position yet. If gpsd has no receiver, or the receiver is unplugged, UXDuck asks GeoClue instead. After plugging a receiver in, turn **Show your location** off and on again.

UXDuck doesn't guess where you are. Until gpsd or GeoClue works, use **Search places** to go to a place or coordinates on the map.

## Prepare a useful report

Include the running version and release stage from `uxduck rpc call daemon/about`, the vehicle's firmware version, the link type, the exact symptom and when it happened. Add the recent message or command receipt and whether telemetry was fresh. For an MCP investigation, include the requested interval, actual coverage, missing keys and truncation flags.

Review screenshots and command output before sharing. They can contain vehicle locations, network addresses and other details of your setup. Onboard DataFlash and ULog analysis is not available through these MCP tools yet.
