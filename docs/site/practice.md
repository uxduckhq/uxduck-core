---
title: Practice
search: Learn to fly a drone with simulated practice exercises
order: 13.6
group: Get started
summary: Follow the Get started checklist, then try short exercises on a simulated vehicle.
---

Practice has short exercises on a simulated vehicle. Use them to learn the controls before you operate a real one.

## Get started

**Get started** in the sidebar, above Fleet, is a checklist. Its first item is a first flight with your simulated vehicle. The steps are to send it somewhere, change its mode and bring it back. Each step is ticked once the vehicle has done it. Later items include a practice flight and another kind of vehicle. The sidebar shows the next item. **See all** opens the whole list on Home. To hide it, choose **Hide Get started** from its **⋯** menu, or **Hide from the sidebar** on Home. **Show in the sidebar** on Home, **Get started in the sidebar** in Settings › General, or **Show Get started** in the command palette brings it back.

## Try one

1. Start a simulated VTOL plane with **Start flying**, or a multicopter with **New simulation**. The tab lists the exercises that fit the vehicle.
2. Open **Practice** from **+** in any tab bar.
3. Choose an exercise and press **Start**. The vehicle restarts at the exercise's starting place, then the exercise begins.
4. Do what each step says, in the Cockpit tab and on the map beside it. A hint appears if a step takes a while.

You see one result at the end, such as "Passed. Home with 31% left.", and UXDuck saves your best result. **Give up** ends an exercise. The vehicle stays where it is.

## The exercises

- **Read the panel**: answer three questions from Telemetry.
- **Bring it home**: the vehicle starts 400 m out with a low battery. Get it home.
- **Mode tour**: Loiter, Guided, Return to launch, then Land.
- **Fly there**: send it to three rings in turn with Go to.
- **Land in the circle**: land inside the ring.

Once you know the basics:

- **Plan the survey**: plan a mission over the field on the Missions page, upload it and fly it in Auto.
- **Timed delivery**: from the ground, reach the drop point, stay 20 s, and land at home within 4 minutes.
- **Hold the box**: by hand, keep it in the box for a minute in Loiter, then in Stabilize. On the VTOL, QLOITER then QHOVER.
- **Through the gates**: by hand, fly through five gates in order. On the VTOL and the plane, in FBWB, with the gates 300 m out.
- **Parameter puzzle**: the vehicle is too slow to reach the ring in time. Find the parameter and fix it.

A PX4 multicopter lists Read the panel, Fly there and Land in the circle, and a PX4 VTOL lists Read the panel. The others use ArduPilot's modes, settings or speeds, so they are for ArduPilot simulations for now.

## Flying by hand

The exercises flown by hand need a controller or your keyboard. **Open Cockpit** in the exercise opens the Cockpit's **Controls** subtab with the keyboard chosen under **Fly with**. To use a controller, choose it there instead. **Fly it by hand** in Get started opens the first of these exercises.

A vehicle in a mode that flies itself, such as GUIDED or a plane's LOITER, barely answers the sticks. While a controller or the keyboard flies it, the Cockpit's status line names the mode. Press the line to open **Controls**, which says the same and has **Open Modes**. You steer in the assisted and manual modes, such as QLOITER (it hovers and holds its place) on the VTOL or LOITER on a multicopter. When the vehicle is disarmed, the line says to arm it next. In a mode that flies itself, the line says to choose a mode you can steer first. Nothing changes the mode until you choose one.

Only commands you send count, not the agent's. Exercises never run on a real vehicle.

From a terminal: `uxduck practice list`, `uxduck practice start mode-tour --vehicle "Sim 1"`, `uxduck practice status`. `uxduck dev replay flight.tlog --practice bring-it-home` judges a recorded flight again and prints each step and the result.
