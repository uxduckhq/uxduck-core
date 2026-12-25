import type { Effects, FetchedInput, PluginTraffic, TickInput } from "@uxduck/sdk";

const LIVE = "https://live.glidernet.org/lxml.php?a=0&y=2";
const CREDIT = "Open Glider Network (ODbL)";
const WAITING = "Waiting for a selected location’s position";
const EXPIRES_S = 60;
const ENGINE_SOURCE_CAPACITY = 500;
const TYPES: Record<string, PluginTraffic["category"]> = {
  "1": "glider",
  "2": "light",
  "3": "rotorcraft",
  "4": "parachute",
  "5": "light",
  "6": "ultralight",
  "7": "ultralight",
  "8": "light",
  "9": "fast",
  "11": "balloon",
  "13": "uav",
};

let pending = false;
let requestedAt = 0;
let retryAt = 0;

function status(note: string, problem = false): Effects {
  return { trafficStatus: { credit: CREDIT, note, problem } };
}

export function onStart(): Effects {
  pending = false;
  requestedAt = 0;
  retryAt = 0;
  return status(WAITING);
}

function bounds(traffic: NonNullable<TickInput["traffic"]>) {
  const angle = traffic.radiusM / 6_371_000;
  const latitude = (angle * 180) / Math.PI;
  let north = -90,
    south = 90,
    east = -180,
    west = 180;
  for (const { latitudeDeg: lat, longitudeDeg: lon } of traffic.references) {
    if (Math.abs(lat) + latitude >= 90) return;
    const longitude =
      (Math.asin(Math.sin(angle) / Math.cos((lat * Math.PI) / 180)) * 180) / Math.PI;
    north = Math.max(north, lat + latitude);
    south = Math.min(south, lat - latitude);
    east = Math.max(east, lon + longitude);
    west = Math.min(west, lon - longitude);
  }
  if (east > 180 || west < -180 || east - west > 180) return;
  const up = (v: number) => Math.ceil(v * 100) / 100;
  return `&b=${up(north)}&c=${-up(-south)}&d=${up(east)}&e=${-up(-west)}`;
}

export function onTick({ traffic, nowMs }: TickInput): Effects {
  if (pending || nowMs < retryAt) return {};
  if (!traffic?.references.length) return status(WAITING);
  if (requestedAt && nowMs - requestedAt < traffic.refreshS * 1000) return {};
  const box = bounds(traffic);
  if (!box)
    return status(
      "The area crosses a pole or the date line. Choose a smaller area on one side for OGN.",
      true,
    );
  requestedAt = nowMs;
  pending = true;
  return { fetch: [{ id: "flarm", url: LIVE + box }], ...status("Checking for FLARM reports…") };
}

const MARKER = /<m\s+a="([^"<>]+)"\s*\/>/y;
const NUMBER = /^-?\d+(?:\.\d+)?$/;

function read(body: string, delayS: number): Effects {
  const xml = body.trim().replace(/^<\?xml [^<>]*\?>\s*/, "");
  if (!xml.startsWith("<markers>") || !xml.endsWith("</markers>")) {
    return status("OGN did not return a live traffic list.", true);
  }
  const traffic: PluginTraffic[] = [];
  let invalid = 0,
    expired = 0;
  let cursor = "<markers>".length;
  const end = xml.length - "</markers>".length;
  while (cursor < end) {
    while (cursor < end && /\s/.test(xml[cursor]!)) cursor++;
    if (cursor === end) break;
    MARKER.lastIndex = cursor;
    const match = MARKER.exec(xml);
    if (!match) return status("OGN returned an unreadable traffic list.", true);
    cursor = MARKER.lastIndex;
    const fields = match[1]!.split(",", 15);
    const [lat, lon, , , alt, , age, track, speed, climb, type, , , id] = fields;
    if (
      fields.length !== 14 ||
      !id ||
      !/^[a-f0-9]{8}$/i.test(id) ||
      !type ||
      !/^(?:[0-9]|1[0-5])$/.test(type) ||
      !age ||
      !/^\d+$/.test(age) ||
      ![lat, lon, alt, track, speed, climb].every(
        (v) => v && NUMBER.test(v) && Number.isFinite(Number(v)),
      ) ||
      Number(speed) < 0 ||
      Number(track) < 0 ||
      Number(track) > 360
    ) {
      invalid++;
      continue;
    }
    if (type === "15") continue;
    const seenAgoS = Number(age) + delayS;
    if (seenAgoS >= EXPIRES_S) {
      expired++;
      continue;
    }
    if (traffic.length === ENGINE_SOURCE_CAPACITY) {
      return status(
        `OGN returned more than the ${ENGINE_SOURCE_CAPACITY} recent reports one source can hold. No new positions shown. Choose a smaller area.`,
        true,
      );
    }
    traffic.push({
      protocol: "flarm",
      address: id,
      category: TYPES[type] ?? "unknown",
      latitudeDeg: Number(lat),
      longitudeDeg: Number(lon),
      altitudeM: Number(alt),
      trackDeg: Number(track),
      groundSpeedMps: Number(speed) / 3.6,
      climbMps: Number(climb),
      seenAgoS,
    });
  }
  const note = [
    traffic.length
      ? "FLARM reports may be delayed. Height reference unknown."
      : "No recent FLARM reports in this area. Not all aircraft appear.",
    expired ? `${expired} omitted at ${EXPIRES_S} seconds or older.` : "",
    invalid ? `${invalid} unreadable ${invalid === 1 ? "report" : "reports"} omitted.` : "",
  ]
    .filter(Boolean)
    .join(" ");
  return { traffic, ...status(note, invalid > 0) };
}

export function onFetched(input: FetchedInput): Effects {
  if (!pending || input.id !== "flarm") return {};
  pending = false;
  if (input.error)
    return status(
      input.error.startsWith("larger than ")
        ? "OGN returned more than the plugin’s 1 MB response limit. Choose a smaller area."
        : "Cannot reach OGN. Check your connection.",
      true,
    );
  if (input.status !== 200) {
    const after = input.headers?.["retry-after"];
    if (after || input.status === 429) {
      const retry =
        after && /^\d+$/.test(after) ? input.nowMs + Number(after) * 1000 : Date.parse(after ?? "");
      retryAt = Number.isFinite(retry) && retry > input.nowMs ? retry : input.nowMs + 60_000;
      return status(
        `OGN asked us to wait. Retrying in ${Math.ceil((retryAt - input.nowMs) / 1000)} seconds.`,
        true,
      );
    }
    return status(`OGN answered ${input.status}. No new positions.`, true);
  }
  const age = Number(input.headers?.age ?? 0);
  if (!Number.isFinite(age) || age < 0)
    return status("Cannot determine the age of OGN reports.", true);
  return read(input.body ?? "", age + Math.max(0, input.nowMs - requestedAt) / 1000);
}
