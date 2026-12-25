---
title: Confirmations
order: 10
group: Use your vehicle
summary: Which commands go on a click and which you press and hold.
---

UXDuck does not ask you to confirm a command. You press and hold commands that could hurt someone or damage the vehicle.

## Click or hold

- **Click:** modes, return to launch, land, take off, going to a place, and setting home or the EKF origin on the ground.
- **Press and hold:** arming and disarming, rebooting, and forcing arm or disarm, on the ground and in flight alike, and setting home or the EKF origin in flight. These buttons have a ring before their name that fills while you hold. They act when it is full. A quick click does nothing and says "Press and hold".

From a shortcut or the action list, a command you hold opens on its own with its button ready: hold **Space** until it fills, or press **Esc** to cancel.

When a vehicle refuses to arm or disarm, the Cockpit tab says why and shows **Force arm** or **Force disarm** to hold.

A PX4 answers a mode change before it has tried it. So its receipt reads accepted only once the vehicle reports the new mode, and rejected with PX4's reason when PX4 refuses, such as "Switching to Offboard is currently not available".

When a vehicle is offline, the Cockpit tab says so once. Commands still go to its last known address and may arrive late.

## Send it to a place

On the Cockpit tab, press **Go to** (or **G**), set the height, then click the map. The vehicle goes there. Each click sends it again, until you press **G**, **Esc** or **Stop**, or show another part of the Cockpit, such as **Modes**. You can also type a latitude and longitude and press Enter.

The options beside **Go to** say what the vehicle does once it gets there. An ArduPlane circles the place, at its own radius or one you set. A PX4 holds there unless you choose **Circle it**, with a radius and direction, which puts it in Orbit around the place. Orbit is not in a PX4's mode list, since it needs a place to circle. Follow Me isn't either, since it follows a target that sends its position and UXDuck sends none.

## Set home

Home is where the vehicle returns to and lands, and where its heights are measured from. On the Cockpit tab, open **Home** and press **Set home**, then click the map: home moves there, on the ground, at the height UXDuck's terrain gives. Press **Esc** or **Stop** when done. **Use vehicle position** moves home to where the vehicle is now, on the ground under it while it is armed, and **Enter coordinates** takes a latitude and longitude, with a height above sea level if you know it.

**Your position** is where you are, set by hand: press **Set your position** and click the map, or enter coordinates. The map's **You** then shows there instead of your device's location, which indoors can be far off. Setting it turns your device's location off, so nothing asks your device while it is set. After **Clear**, **Show your location** asks your device again. It stays in this browser.

Under **Advanced**, **Set EKF origin** gives an ArduPilot vehicle without GPS the point its position estimate is measured from, in the same way, and **Use your position** puts it at your position, on the ground. ArduPilot takes an EKF origin only while it has none, and a home only once it has an origin, so a vehicle without GPS needs its origin first.

A vehicle with an EKF origin but no position of its own is shown at its origin, hollow and named "· EKF origin", and the map's bar says so. It is not where the vehicle is: a Rover or a Plane without GPS reports no position at all, and a Copter reports its origin.

From the command line: `uxduck command set-home --lat -35.3619 --lon 149.1652`, or with no position for where the vehicle is, and `uxduck command set-ekf-origin --lat … --lon …`.

## Approvals

When an agent asks to send a command, you approve it once. **Settings › Approvals** lists what you always allowed, each with **Reset**.
