# Files Mission Planner saved

Each was drawn and saved in Mission Planner 1.3.83 for these tests, on
2026-12-27, under Mono on Linux.

- `mission.waypoints` and `mission.mission` are the same mission: a take-off, a
  waypoint above home, one above sea level, one above terrain, and a return. The
  `.mission` file has one `frame` for all five, the one the altitude box showed
  as it was saved, so the waypoint at 650 m above sea level says 650 m above
  terrain. The `.waypoints` file has each one's own.
- `survey.waypoints` is a survey as Mission Planner makes one: loose waypoints
  with a camera command at each end of a line.
- `area.poly` is a drawn area, and `fence.fen` the older fence, whose first
  point is where a plane returns to.
- `fence.waypoints` has a corner's number where its height would be.
- `rally.ral` is the older rally file. Its heights are above home.
