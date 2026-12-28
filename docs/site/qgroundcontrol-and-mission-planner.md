---
title: QGroundControl and Mission Planner
search: Use UXDuck with QGroundControl and Mission Planner plans, logs and telemetry
order: 7.8
group: Use your vehicle
summary: Open QGroundControl and Mission Planner plans, save plans for them, and run either one beside UXDuck on the same vehicle.
---

You can keep using QGroundControl or Mission Planner beside UXDuck. Plans go both ways, both apps can hear the same vehicle, and their flights show up in your Logbook.

## Open their plans

On the **Missions** page, under **Plans**, choose **Open files…** or drop the files there. UXDuck reads:

- **QGroundControl**: `.plan` files.
- **Mission Planner**: `.waypoints` files, `.mission` files, `.poly` areas, and fence and rally files. Choose a mission, its fence and its rally points together to get one plan.
- **KML**: an area becomes a fence, and a line becomes waypoints.

UXDuck lists what it left out or read differently. Look through that list and the plan's checks before you upload.

### Surveys from QGroundControl

A survey or corridor flies as QGroundControl saved it, with the same lanes, photos and heights. If you change it in UXDuck, UXDuck draws the lanes again and says what that changed. **Undo** brings back the ones from the file.

A structure scan opens as its items. ArduPilot 4.7 and earlier refuse one of its camera commands, so UXDuck warns you before you upload it.

### Mission Planner's .mission files

Use the `.waypoints` file when you have both. Mission Planner saves one height reference for a whole `.mission` file, so a waypoint measured from something else opens at the wrong height. UXDuck can't tell which ones, so it says so when you open one.

## Save a plan for them

In a plan's **…** menu, choose **Save as QGroundControl plan** or **Save as Mission Planner files**. UXDuck names the files it saved and says what they leave out, such as the fence's ceiling. From a terminal:

```
uxduck plan export "Ridge survey" --format qgc --to ~/Documents
uxduck plan export "Ridge survey" --format mission-planner --to ~/Documents
```

Mission Planner keeps the mission, the fence and the rally points in separate files. In its Plan screen, choose **Mission**, **Fence** or **Rally** over the map, then **Load File**. A fence opened under **Mission** becomes mission items.

PX4 missions can't hold a height above terrain, so a plan for PX4 is saved with heights above sea level. If UXDuck doesn't know the ground's height somewhere yet, it says so.

You can change a UXDuck survey in QGroundControl. QGroundControl then draws its own lanes, which can start up to one lane's width from UXDuck's.

## Fly with both open

1. On **Fleet**, choose **Add link**, then **Forward to a program**.
2. Enter the other app's address. QGroundControl and Mission Planner both listen on `127.0.0.1:14550` unless you change it.
3. Leave **Access** on **Both ways**, so the other app can load the vehicle's parameters and mission.
4. Open the other app. QGroundControl connects by itself. If Mission Planner doesn't, choose **UDP** beside its **Connect** button, press **Connect** and keep port 14550.

Either app can then command the vehicle, so agree who is flying. After one app uploads a mission, read it again in the other before you fly it. [Connect a vehicle](connect-a-vehicle.md#forward-to-another-ground-station) has the command for a computer without a screen.

With **One way, to the program**, nothing the other app sends reaches the vehicle, not even a request to read something. QGroundControl then shows the vehicle's position, mode and battery, but not its parameters or mission, and an error for each thing it couldn't load.

### A step at 0°, 0° on PX4

Another app can send a mission with a take-off that has no position. PX4 reads it as 0°, 0° and flies to that point, which is in the sea off West Africa. UXDuck names the step in red on the vehicle's mission and in the Cockpit, draws it in red on the maps, and **Plan on the vehicle** fails in the preflight checks.

To fix it, open the mission under **On vehicles** on the **Missions** page, turn on **Edit** and save it to the vehicle. ArduPilot reads 0°, 0° as where the vehicle is, so it has no such problem.

## Replay their flights

UXDuck Desktop finds the flights QGroundControl and Mission Planner saved on this computer and lists them in the Logbook. They replay from where they are, and nothing is copied. See [Log folders](replay.md#log-folders).

## Move parameters

Mission Planner's `.param` files and QGroundControl's `.params` files open as saved parameters. UXDuck saves in Mission Planner's format, which QGroundControl reads too. See [Saved parameters](parameters.md#saved-parameters).
