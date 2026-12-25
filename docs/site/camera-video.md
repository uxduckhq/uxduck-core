---
title: Camera video
search: Drone camera video over RTSP or UDP, with KLV and recordings
order: 7
group: Use your vehicle
summary: Receive H.264 or H.265 camera video over RTSP or UDP, resolve port conflicts and find recordings.
---

Watch and record your vehicle's camera beside the map, and see on the map where it's looking.

## A webcam, USB camera or analog FPV receiver

Connect the camera, or the receiver's yellow RCA video output through a USB
capture adapter, to the computer running UXDuck. In a Camera tab choose **Add a
camera › Webcam or USB capture adapter**, choose the device and press **Connect
camera**. The adapter needs a driver that works with your operating system. The product
title alone does not confirm this.

Use **Camera default** for webcams and USB cameras. For analog FPV, choose **PAL**
or **NTSC** to request the matching input mode, correct the 4:3 picture shape and
deinterlace each field. Camera default also lets you specify picture size and
frame rate. Some analog adapters need their input/standard configured in their
driver. In **Camera settings**, choose the vehicle by hand. **Capture settings**
changes the mode. **Pause capture** closes the device, and **Resume capture** opens
it again.

UXDuck captures and records in the background. **Record**
continues with every tab and window closed. Unplugging ends the current recording
segment. Reconnecting the same device resumes capture and recording in another
segment. Quitting UXDuck stops capture. An adapter without a stable identity may
need selecting again after a reconnect or a change of USB port. Sound is not
captured.

```
uxduck video devices
uxduck video capture "<device id>" --standard pal
uxduck video list
uxduck video record <source id>
uxduck video record <source id> --stop
uxduck video pause <source id>
uxduck video resume <source id>
```

UXDuck encodes video from local cameras and saves the capture settings
with the recording. Network-camera originals keep their existing path.

## Send the stream to UXDuck

1. Set the camera to send to this computer's address on UDP port **5600**: MPEG-TS, plain or in RTP, or H.264 or H.265 in RTP as QGroundControl expects.
2. A notification says **Video from …**. When UXDuck knows whose camera it is, a Camera tab opens beside the map with it. Otherwise choose **Open video**.

A camera that the autopilot announces appears under its vehicle automatically. Otherwise, select the vehicle and choose the camera in the Camera tab. UXDuck remembers that choice for the vehicle.

A camera is named by its address, such as `udp://127.0.0.1:5600`. **Rename** gives it a name of your own. Two streams to the same port show as two cameras, but giving each its own port is more reliable.

The Camera tab shows the selected vehicle's cameras: one large, the others small below it. Click a small one to show it large.

## An RTSP camera, or another port

In a Camera tab, choose **Add a camera** and give its RTSP address, with its user and password if it has them, or another UDP port. An RTSP camera can send H.264, H.265 or MPEG-TS. Give it a name, such as Front, to see that instead of its address. A vehicle's page lists its cameras and has **Add camera** too.

A port's camera shows straight away, waiting for video, so you can name it and choose its vehicle before anything is switched on. The first stream to arrive on the port becomes it. From a terminal:

```
uxduck video add rtsp://admin:password@192.168.144.25/main
uxduck video add udp:5601 --name Front
uxduck video remove udp:5601
```

A camera with more than one video track, such as a gimbal's day and thermal cameras, plays its first. Camera settings says how many more it offers and lets you choose. From a terminal, add `#track=2` to the address. `uxduck video list` shows each camera's tracks.

H.264 plays everywhere. H.265 plays in Chrome, Edge, Firefox and Safari where the computer's graphics can decode it: Macs, most Windows computers (Edge and Firefox may also need the HEVC Video Extensions) and Linux with VA-API.

UXDuck listens on 5600 by default, as QGroundControl does, so only one of them can have the port. Use another port, or none:

```
uxduck daemon --video-port 5601
uxduck daemon --video-port off
```

## Disable a camera without removing it

Open **Camera settings**, choose a camera you added and turn off **Enabled on this computer**. You can also edit the camera under **Cameras** on its vehicle's page.

UXDuck stops showing and recording that camera here, including when you arm the vehicle or choose **Record all**. Its settings and earlier recordings stay saved. This doesn't switch off the hardware or change another computer's settings.

To use it again, open the list in **Camera settings**, choose the camera marked **disabled** and turn the switch back on.

## In a window of its own

In UXDuck Desktop, **Open in new window** on a camera, or **Open Front in a new window** in the command palette, shows it in a window you can move to another screen. The window has the Camera tab's choices: one camera, its vehicle's cameras in a grid, or **Every camera**, from every vehicle. Press **F** to fill the screen with it. While it is open, the Camera tab says the camera is showing in another window, with **Show window** and **Show here**. Closing the main window closes its video windows.

Keyboard control keeps flying while you click in a video window, and Esc there turns it off. Switching to another app turns it off, and UXDuck says so.

## What the camera sees

A camera that sends KLV (MISB ST 0601) draws what it sees on the map under its vehicle, and Telemetry lists where it is and where it looks. The KLV can come inside MPEG-TS or, from an RTSP camera, in a separate track beside the video. If the camera refuses that track, its video still plays and Camera settings says so.

## The camera's own controls

A camera that speaks the MAVLink camera protocol has its own controls in the Camera tab, above its picture, or at the top of the tab when its video does not arrive here. UXDuck shows only the controls the camera supports:

- **Photo mode** and **Video mode**.
- **Photo to card**, and photos at an interval: give the seconds between them, press **Start interval**, and later **Stop interval**.
- **Record to card** and **Stop card recording**, with the camera's own count of the recording.
- **Zoom** and **Focus**, a step at a time, and **Autofocus**.
- The card: how many photos it holds and the room left on it. The line follows the card as it fills, is formatted or is swapped. Open it to see the photos the camera took while UXDuck listened, each with where it was taken, and to **Reset settings** or hold **Format card**. Formatting erases every photo and video on the card.

Each control shows the camera's response: waiting, in progress, accepted, or refused with the reason. A full card refuses photos and recordings until it is formatted or changed. A camera that only sends video has no controls. A camera that has not identified itself yet has none either.

The list of photos shows the newest 20 and says how many there are, **Show 50 earlier** reads the ones before them, and **Show all** reads every one. The list is cleared when UXDuck stops or when you format the card.

UXDuck lists the newest 100,000 photos from a camera, because the list is held in memory and the camera decides how many it reports. A camera taking a photo every second reaches that after 28 hours. After that, the oldest photos are removed from the list, and the list says how many older photos are not shown. The photos themselves stay on the camera's card.

A camera sends the details of each photo as it takes it. If the details of a photo are missing, UXDuck requests them, a few photos at a time. The list says how many requests are still open. A photo requested three times without an answer is counted as lost. If a camera sends no details for 64 photos in a row, UXDuck stops requesting them. The list then says how many photos were requested and lost, and how many were not requested. UXDuck starts requesting again once the card is formatted, or once the camera has disconnected and reconnected. UXDuck sends no requests while the camera itself is not responding, so those photos are not counted as lost.

These photos and recordings stay on the camera's card. **Take a photo** and **Record** in the toolbar keep the picture on this computer, and with **Also save on the vehicle** they send the camera the same commands. If a camera records only in video mode and is in photo mode, UXDuck does not send it the recording command. The Camera tab says the card is not recording. UXDuck does not switch the camera's mode for you. Press **Video mode**, then **Record to card**.

Agents and other programs use the same commands:

```
uxduck rpc call camera/list
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"take-photo"}}'
uxduck rpc call camera/images --json '{"cameraId":"CAMERA_ID","before":25,"limit":20}'
```

`camera/list` carries each camera's newest 20 photos, and `photosListed` says how many there are. `camera/images` reads the ones before them: `before` is the `index` of the first photo already read, and `earlier` in the answer says how many come before the page. When older photos are not listed, `photosDropped` in `camera/list` and `dropped` in `camera/images` say how many, and `photosNotListed` and `notListed` say it in words.

## The camera's own settings

Some cameras describe their own settings in a file called a camera definition. UXDuck reads the file and lists those settings under **Its own settings** in Camera settings. They can include exposure, ISO, video resolution and anything else the maker added. A new camera does not need a new version of UXDuck.

- A setting with a list of values is a menu, and one with a range takes a number. A setting the camera sets itself is shown and cannot be changed.
- One setting can disable another. For example, a camera may not accept an ISO while exposure is automatic. A disabled setting stays in the list without its control and names the setting that disables it.
- Each change shows the camera's response: waiting, accepted, or refused with the reason. Once the camera accepts, UXDuck reads the value back. It also reads any other settings that the file says may change with it.
- **Read again** reads every value from the camera.
- Settings that the file gives no control for, such as the camera's mode, are not listed. The Camera tab already has them.
- UXDuck reads at most 1,024 names from one camera's list of settings, because the list is the camera's own to send. When a camera lists more, Camera settings says how many were read and how many were not, and a setting that shows no value may be one that was not read.
- Text in the file, such as a setting's description, is kept to 256 characters. Longer text is shown cut and ends in …, and Camera settings says how many texts were cut.

A camera usually serves the file itself over MAVLink FTP, and UXDuck fetches that without asking. A camera can name an `http` or `https` address instead. UXDuck Desktop then shows the address and fetches the file only when you press **Fetch the file**. UXDuck Web does not fetch from an address and says so. The file is read as a list of settings and nothing in it is run. UXDuck keeps the file with its version and fetches it again only when the camera names another version.

A file that is missing, larger than 1 MiB or not a camera definition is not used. Camera settings says why, and the camera's picture and its other controls work as before.

A camera that communicates only through its autopilot has no settings here. UXDuck can only read settings from a camera that is a MAVLink component.

Agents and other programs read and change the same settings:

```
uxduck rpc call camera/settings --json '{"cameraId":"CAMERA_ID"}'
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"set-setting","name":"CAM_ISO","value":800}}'
```

## A thermal picture, and tracking

A camera with more than one sensor has **Picture from** among its controls, with **Daylight** and **Thermal**. The selected button is the picture the camera reports it is sending. It changes once the camera has switched. While the thermal picture shows, the range the camera reports appears beside the buttons, such as "Thermal range 12.0 to 38.5 °C". If the camera reports its warmest and coldest points, they are marked on the picture. UXDuck shows what the camera reports and measures nothing itself.

A camera that tracks has **Track**. Press it, then click a point in the picture, or drag a box round what to track. Enter tracks the middle of the picture, and Escape cancels. A camera that tracks only points takes the middle of a box, and one that tracks only boxes takes a small box round a click. The picture then has a ring or a box where the camera says its target is, which stays on the target as the vehicle and the gimbal move. The controls say "Tracking a point" or "Tracking a box", and **Stop tracking** ends it. When the camera also reports where its target is on the ground, the map and the 3D map mark the place with a red ring.

- "Target lost. The camera cannot find it in its picture." means the camera still tracks and cannot see its target. The ring goes until the camera finds it again.
- "The camera has not said what it tracks for 5 s." means the camera has stopped reporting. The ring stays where the target last was, dashed and dimmed.
- A camera that refuses to track says why, as its other controls do.

Without **Track** pressed, a drag on the picture turns the gimbal as before. The camera decides whether the gimbal follows the target. The camera does the tracking. UXDuck sends the request, shows the camera's response, and never steers the vehicle to a target.

**Picture from** appears only if the camera reports a second sensor. **Track** appears only if the camera reports that it supports tracking.

Agents and other programs use the same commands. `camera/list` has each camera's `sources` and whether its stream is `thermal`, and the vehicle's telemetry has what the camera tracks (`camera.tracking`, `camera.tracking_x`, `camera.target_latitude_deg` and the rest) and its range (`camera.thermal_min_degc`, `camera.thermal_max_degc`). A point and a box are given as shares of the picture, from 0 at the left and the top to 1 at the right and the bottom.

```
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"set-source","source":"thermal"}}'
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"track-point","x":0.5,"y":0.75}}'
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"track-rectangle","left":0.25,"top":0.5,"right":0.5,"bottom":0.75}}'
uxduck rpc call camera/command --json '{"cameraId":"CAMERA_ID","action":{"type":"stop-tracking"}}'
```

## The gimbal

A vehicle with a gimbal that speaks the MAVLink gimbal protocol has a row for it at the top of the Camera tab. UXDuck finds the gimbal by asking the autopilot and every component for one, so there is nothing to set up. The row says who is in control of it (UXDuck, no one, the autopilot, the mission, or another MAVLink system and component) and where it points: its pitch, and its yaw from the vehicle's nose or from north.

- **Drag on the picture** to turn the gimbal. The picture moves with the pointer, so dragging right turns the gimbal left and dragging down tilts it up. While you drag, the picture shows where the gimbal will point. UXDuck sends the command once, when you let go.
- **Centre** points it level and straight ahead.
- **Follow nose** lets its yaw turn with the vehicle. **Hold north** keeps its compass heading while the vehicle turns.
- **Pitch**, **Yaw** and **Point** send an angle you type. Pitch is from the horizon with down negative. Yaw is from the nose with right positive, or from north while the gimbal holds north.
- **Look here** in the map's menu, on a right-click or a long press, keeps the gimbal looking at that place on the ground. It appears only if the gimbal's manager reports that it can point at a place. PX4's manager does not.

UXDuck takes control of the gimbal automatically before turning it. It gives control back about 15 seconds after the last movement. If you press **Take control**, UXDuck stays in control until you press **Give back control**.

When the autopilot, a mission's gimbal step or another station has the gimbal, turning it would take it from them, so UXDuck asks first: **Take the gimbal** or **Leave it**. An ArduPilot autopilot does not say when a mission has the gimbal, so UXDuck works it out from the mission being flown.

While a Camera tab or the 3D map's Drone camera shows the gimbal, UXDuck asks it to say where it points ten times a second, and once a second otherwise.

A gimbal can stop responding while its autopilot still answers for it. Its row then shows when the gimbal last responded, and says that a command may be accepted without moving the gimbal. The angles beside it are marked as possibly out of date. The Cockpit's Controls and **Look here** say the same. The buttons stay, because the autopilot still accepts the commands. The warning disappears when the gimbal responds again.

### With PX4

A PX4 autopilot that manages a gimbal (`MNT_MODE_IN` 4) turns it only for whoever is in control, so UXDuck takes control in its own name before each movement. PX4 says who is in control once every two seconds, so the row can be that far behind. If UXDuck's link is lost while a controller turns the gimbal, PX4 stops it about two seconds later. PX4 takes the gimbal itself when the vehicle returns or lands and when a mission ends in the air. It centres the gimbal and then leaves it with no one. PX4 turns the gimbal for a mission only once the mission is in control of it, so UXDuck uploads a **Set gimbal control** command ahead of each **Point gimbal** step of a plan. The vehicle then holds one more item than the plan for each such step, and the upload says how many were added. At each of those steps the mission takes the gimbal from whoever has it, UXDuck and a companion computer included. If you press **Take control**, you control the gimbal until the plan's next Point gimbal step. A mission that is resumed points the gimbal again as its last Point gimbal step did. After a mission that lands with its own Land step, PX4 leaves the gimbal where the last step pointed it, with the autopilot in control, until you press Take control.

When a gimbal reports that something is wrong with it, such as a motor, power or encoder fault, its controls say so: "The gimbal reports a motor fault. It may not point where it is asked." UXDuck still sends it your commands.

Agents and other programs use the same commands:

```
uxduck rpc call gimbal/list
uxduck rpc call gimbal/command --json '{"gimbalId":"GIMBAL_ID","action":{"type":"point","pitchDeg":-30,"yawDeg":20}}'
uxduck rpc call gimbal/command --json '{"gimbalId":"GIMBAL_ID","action":{"type":"look-at","latitudeDeg":47.3977,"longitudeDeg":8.5456}}'
```

The other actions are `centre`, `follow`, `hold-north`, `take-control` and `release-control`. A command that takes the gimbal from the autopilot, a mission or another station is refused until it is sent again with `"confirm":true`. An agent's is put to you first.

### With a controller or the keyboard

A controller or the keyboard that flies the vehicle turns its gimbal too. If the vehicle has more than one gimbal, they turn the first.

- **A gamepad's direction pad** tilts and turns the gimbal at 30 degrees a second while it is held. It is set in the built-in Mode 2 and Mode 1 layouts and in a mapping made from them. A mapping you made before this version keeps its buttons as they were.
- **Any button** can be held to tilt or turn the gimbal. In a mapping's editor, choose one of the four under **Gimbal, while held** for the button.
- **An input that springs back to its centre**, such as a trigger or a spare stick on a radio, can be given to **Gimbal pitch** or **Gimbal yaw** under **Other inputs**. The further it is pushed the faster the gimbal turns, up to 30 degrees a second, and **Reversed** turns it the other way. Each of the two takes one input.
- **The keyboard**, while keyboard control is on: **I** and **K** tilt the gimbal up and down, and **J** and **L** turn it left and right, at 30 degrees a second.

The gimbal stops when you let go. It also stops when the controller is unplugged or released, when keyboard control ends or its window stops sending keys, and when UXDuck is closed. The first push takes control as a drag does, and UXDuck gives control back about 15 seconds after you let go.

A controller never takes the gimbal from anyone else. While the autopilot, a mission or another station has the gimbal, nothing is sent. The Cockpit's Controls, the Camera tab and a notification say so. Press **Take control** there, answer **Take the gimbal**, and push again.

If the link to the vehicle is lost while you are pushing, UXDuck cannot tell the gimbal to stop. ArduPilot stops turning it about 3 seconds after the last rate it heard. Another gimbal manager may keep turning until the link returns, when UXDuck sends the stop.

## Recording

UXDuck records each camera while its vehicle is armed. Change this in **Settings › Video**, or choose **Record** in a Camera tab to start now. Recordings are listed in the Camera tab and play there. They are saved in **UXDuck** in your Movies folder (Videos on Windows and Linux). **Show in Finder** opens it.

```
uxduck video recordings
```

## A simulation's camera

In UXDuck Desktop, a simulation started with **Camera** ticked has a camera in the Camera tab like any other, and one started with **Gimbal** ticked has a gimbal that its autopilot manages. Both are offered with ArduPilot and with PX4. Its picture is the 3D map's view from the vehicle: where the gimbal points, and as far as the camera has zoomed. It records, takes photos and opens in a window of its own as a real camera's video does. It serves a definition file of its own, so **Its own settings** in Camera settings can be tried with no hardware. With no map key the picture is a plain globe with a grid on it.

A UXDuck window on the computer that runs the simulation draws the picture, so one has to be open there. UXDuck Desktop keeps drawing while its window is minimised or covered. A browser tab on that computer draws only while it is shown. When nothing draws the picture, the Camera tab says why. The picture is drawn only while someone watches the camera or it is being recorded.

### Other kinds, and faults

Under **Advanced** in New simulation, **Kind of camera and gimbal** gives an ArduPilot simulation another kind than the full camera with a separate gimbal: a video-only camera, a camera that takes photos in photo mode and records in video mode, a camera and gimbal in one unit that manages its own gimbal, or a thermal and tracking camera with its gimbal. A video-only camera has no settings of its own. Snapshots and **Start again** keep the kind. A PX4 simulation carries the full camera and the separate gimbal only.

The thermal and tracking camera is one unit too, with a second, thermal picture and tracking. Its thermal picture is the daylight one in false colour, so it shows what is bright and not what is warm, and the range it reports is a fixed scale from 0 to 100 °C that measures nothing. It tracks a place on the ground, which it takes as flat and at home's height, and turns its own gimbal to keep the place in the middle of its picture. Point the gimbal yourself and it stops following, and goes on tracking until you press **Stop tracking**.

The simulation's page has **Simulated faults**, with a switch for each thing that can go wrong: the camera or the gimbal stops responding, the card is full, a command you choose is refused or takes five seconds, the gimbal's motor fails, or the autopilot holds the gimbal. The Camera tab shows each as it would for real hardware with that fault. A fault lasts until you switch it off or the simulation stops, and a full card ends when you format it. A PX4 simulation has no faults to switch yet.

```
uxduck sim start --autopilot px4 --vehicle multicopter --camera --gimbal
uxduck sim start --camera --gimbal --payload-profile integrated
uxduck sim faults LINK_ID
uxduck sim fault LINK_ID card-full on
uxduck sim fault LINK_ID command-refused on --command 2000
```

The kinds are `stream-only`, `photo-video`, `integrated` and `thermal-tracking`. `sim faults` lists the faults a simulation can have, why it cannot have the others, and the commands one can name.

## When it does not play

```
uxduck video list
uxduck video probe --port 5600
```

`probe` shows what UXDuck receives and why it does or does not play.
