---
title: Air traffic
search: ADS-B FLARM OGN air traffic near your drone
order: 9.5
group: Use your vehicle
summary: See nearby aircraft from ADS-B receivers, adsb.lol and FLARM via the Open Glider Network.
---

Open **Airspace**, beside Telemetry. It lists every source of traffic with its switch, then aircraft near your vehicles, nearest first. Traffic helps you see. It is never complete.

To try it without a receiver, tick **Simulated aircraft nearby** in New simulation. Five made-up aircraft, named SIM…, fly around that simulated vehicle.

## Traffic on the map

Traffic starts with saved limits of **10 km horizontally** and **1 km above or
below** your selected locations. The 3D map uses small neutral dots; hover or tap
for callsign and altitude details. You can choose to keep labels visible.

Open the map's **Traffic** dropdown or **Airspace → Traffic display and alerts**
to change either threshold or turn it off. Choose all vehicles, individual
vehicles, your device location, or named ground locations entered as coordinates
or picked on the map. While the settings are open, dashed rings show display
range and solid amber rings show alert range, with altitude bands in the legend.

**Nearby**, **All received**, and **Off** in Layers and On-screen display are
shortcuts to these same choices for both maps. Nearby restores the saved numeric
limits; All received disables both limits; Off hides the map traffic. There is
no additional fixed 3D cutoff. Airspace still lists received aircraft with reasons
when they are filtered from the map. An aircraft with an unknown altitude shows
on the 2D map and in Airspace, but the 3D map leaves it out unless it sets off an
alert; unavailable locations are explained rather than hiding everything.

Alerts are independently configurable, enabled by default within **2 km** and
**300 m above or below** every vehicle with a current position. Neither arming
nor disarming changes your filters, alert settings or refresh interval.

## A vehicle's ADS-B receiver

A vehicle with a receiver (ArduPilot `ADSB_TYPE` set) appears under its name as soon as it reports aircraft. Turn its switch on to use them. Each vehicle is off until you do.

## A receiver on your network

A Raspberry Pi with an RTL-SDR stick and its antenna outside:

1. Install readsb on the Pi:

   ```sh
   sudo bash -c "$(wget -O - https://raw.githubusercontent.com/wiedehopf/adsb-scripts/master/readsb-install.sh)"
   ```

2. In UXDuck Desktop, open Airspace, choose **Add receiver**, keep **SBS-1 over TCP** and enter the Pi's address, such as `raspberrypi.local`. UXDuck connects to port 30003.

For a Stratux, choose **GDL90 over UDP** and port `4000`, with this computer on the Stratux's Wi-Fi.

## A USB stick on this computer

Plug an RTL-SDR stick with an antenna into the computer UXDuck Desktop runs on.

1. Install readsb. On a Mac: `brew install readsb`.
2. In Airspace, choose **Add receiver** and **A USB receiver stick on this computer**. UXDuck starts readsb on the stick.

If readsb is missing or the stick is unplugged, its row says so.

## FLARM via Open Glider Network

In UXDuck Desktop, open **Airspace** and turn on **FLARM via Open Glider Network**. It is off by default. You don’t need a receiver, an account or an API key.

Each refresh, your computer asks `live.glidernet.org` directly for one rectangle covering the locations you selected and any vehicles covered by traffic alerts. The request reveals the approximate area to OGN, not your vehicle names. For a fixed site without a connected vehicle, add a ground location under **Traffic display and alerts**.

Look for **FLARM via OGN** in Airspace and `OGN-` track numbers on the 2D map. These are temporary, not registrations. The feed does not confirm the altitude reference, so UXDuck shows the reported height as uncertain and never subtracts it from your vehicle’s altitude. Reports fade after 10 seconds and expire after 60 seconds, including the age OGN reports.

This is an internet feed, not a FLARM collision warning receiver. Reports can be late or missing because of coverage, privacy choices and connectivity. An empty map never means the airspace is clear.

### Replay FLARM traffic

When the source is on, Desktop saves the FLARM reports it receives during a flight on this computer. Open the flight in **Logbook** here to see the recorded traffic in **Airspace** and on the 2D map. You can turn the live source off before replaying. Pausing freezes the report ages. Seeking shows what was available then, not today’s traffic. There is no backfill for gaps or older flights.

Deleting the local flight removes its traffic history. The recording does not sync to your account or travel with shared links, telemetry logs or exported flight files.

Data: [Open Glider Network](https://www.glidernet.org/ogn-data-usage/) under the [Open Database Licence](https://opendatacommons.org/licenses/odbl/1-0/). Respect device tracking privacy choices and do not redistribute OGN data older than 24 hours.

## adsb.lol

Turn on **adsb.lol** in Airspace to see aircraft from adsb.lol's community network. This computer sends adsb.lol the area your vehicles are in, within adsb.lol's free 500 requests a day.
