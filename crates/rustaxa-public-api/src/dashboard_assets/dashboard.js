"use strict";

const $ = (id) => document.getElementById(id);
const numberFormat = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const utcFormat = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23", timeZone: "UTC",
});
const svgNamespace = "http://www.w3.org/2000/svg";
const priorities = ["High", "Medium", "Low"];
const origins = {
  local_production: "Local production",
  local_historical: "Historical local block",
  local_author: "Local author",
  remote: "Remote author",
};
const staleAfterMs = 3000;
const pendingLimit = 4;
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const dispatchHandlers = {
  DagBlockPacket: "DAG handler", DagSyncPacket: "DAG handler", GetDagSyncPacket: "DAG handler",
  VotePacket: "Vote handler", GetNextVotesSyncPacket: "Vote handler", VotesBundlePacket: "Vote handler",
  PillarVotePacket: "Vote handler", GetPillarVotesBundlePacket: "Vote handler", PillarVotesBundlePacket: "Vote handler",
  PbftSyncPacket: "PBFT handler", GetPbftSyncPacket: "PBFT handler", PbftBlocksBundlePacket: "PBFT handler",
  StatusPacket: "Status handler", TransactionPacket: "Transaction handler",
};

let latest;
let visible;
let freshUntil;
let freshnessTimer;
let polling = false;
let paused = false;
let viewGap = 0;
const pending = [];
let selectedBlock;
let selectedTrace;
let activeStage = 0;
let blocks = new Map();
let dagSignature;
let dagScrollToEnd = true;
let traces = [];
let retainedTraceIds;

function text(id, value) {
  if ($(id).textContent !== value) $(id).textContent = value;
}

function element(tag, value, className) {
  const node = document.createElement(tag);
  if (value !== undefined) node.textContent = value;
  if (className) node.className = className;
  return node;
}

function svg(tag, attributes, value) {
  const node = document.createElementNS(svgNamespace, tag);
  for (const [key, attribute] of Object.entries(attributes)) node.setAttribute(key, attribute);
  if (value !== undefined) node.textContent = value;
  return node;
}

function fact(label, value, wide = false) {
  const item = element("div", undefined, wide ? "wide" : undefined);
  item.append(element("dt", label), element("dd", value ?? "Unknown"));
  return item;
}

function count(value) {
  return value == null ? "Unknown" : numberFormat.format(value);
}

function age(value) {
  if (value == null) return "Unknown";
  if (value < 1000) return "Under 1s";
  const seconds = Math.floor(value / 1000);
  if (seconds < 60) return seconds + "s";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return minutes + "m " + seconds % 60 + "s";
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours + "h " + minutes % 60 + "m";
  return Math.floor(hours / 24) + "d " + hours % 24 + "h";
}

function short(value) {
  if (value == null) return "Unknown";
  return value.length > 18 ? value.slice(0, 10) + "…" + value.slice(-6) : value;
}

function label(value) {
  return value == null ? "Unknown" : String(value).replaceAll("_", " ");
}

function decision(value) {
  return {
    socket_write_succeeded: "Local socket write succeeded",
    socket_write_failed: "Local socket write failed",
    socket_write_rejected: "Local socket writer rejected before I/O",
    socket_destination_expired: "Destination session expired before write",
  }[value] ?? label(value);
}

function time(value) {
  return value == null ? "Unknown" : utcFormat.format(value) + " UTC";
}

function restoreFocus(container, key) {
  if (key === undefined) return;
  const target = [...container.querySelectorAll("[data-key]")].find((node) => node.dataset.key === key);
  (target ?? container).focus({ preventScroll: true });
}

function refreshStatus() {
  if (!latest) return;
  clearTimeout(freshnessTimer);
  const remaining = freshUntil - performance.now();
  const stale = !(remaining > 0);
  if (stale) settlePacketRoutes();
  $("freshness").dataset.state = stale ? "stale" : "live";
  const status = stale ? "Stale · last sample " : "Live · ";
  text("freshness", status + time(latest.sampled_at_ms));
  if (!stale) freshnessTimer = setTimeout(refreshStatus, Math.ceil(remaining));
}

function renderHealth(sample) {
  const validator = ["Validator", sample.chain_id == null ? null : "Chain " + count(sample.chain_id), sample.validator]
    .filter(Boolean).join(" · ");
  text("validator", validator);
  const catchingUp = sample.peer_count > 0 && sample.gap > 0;
  let title = "Tracking the chain";
  let detail = "At or ahead of the highest reported peer period.";
  if (sample.peer_count === 0) {
    title = "No peers";
    detail = "Waiting for a peer to report its status.";
  } else if (sample.peer_count == null) {
    title = "Peer status unavailable";
    detail = "Waiting for a sample of connected peers.";
  } else if (catchingUp) {
    title = "Catching up";
    detail = count(sample.gap) + " periods behind the highest reported peer period.";
  } else if (sample.peer_target_period == null || sample.gap == null) {
    title = "Unknown peer target";
    detail = "Waiting for a peer period and a local finalized period to compare.";
  }
  $("state").dataset.state = catchingUp ? "catching-up" : "";
  text("state", title);
  text("state-detail", detail);
  $("catch-up").hidden = !catchingUp;
  if (catchingUp) renderProgress(sample);

  text("finalized", count(sample.finalized_period));
  text("finalized-age", sample.last_finalized_age_ms == null ? "Age unknown" : age(sample.last_finalized_age_ms) + " ago");
  text("target", count(sample.peer_target_period));
  text("target-note", sample.peer_count === 0 ? "No connected peers" : "");
  text("peer-count", count(sample.peer_count));
  text("local-age", sample.last_local_dag_age_ms == null ? "Unknown" : age(sample.last_local_dag_age_ms) + " ago");

  $("pbft-values").hidden = sample.pbft == null;
  text("pbft-status", sample.pbft == null ? "Consensus status unavailable." : "Current consensus state");
  if (sample.pbft != null) {
    text("pbft-period", count(sample.pbft.period));
    text("pbft-round", count(sample.pbft.round));
    text("pbft-step", label(sample.pbft.step));
  }

  text("sample-time", "Sample " + count(sample.sequence) + " · " + time(sample.sampled_at_ms));
}

function renderProgress(sample) {
  const change = sample.gap_change;
  const window = sample.gap_window_ms;
  text("gap", count(sample.gap));
  text("gap-window", window == null ? "" : "Change over " + age(window).toLowerCase());
  text("gap-change", change > 0 ? "+" + count(change) : count(change));
  const progress = $("sync-progress");
  progress.hidden = !(change < 0);
  if (change < 0) {
    const previous = sample.gap - change;
    progress.max = previous;
    progress.value = -change;
    progress.setAttribute("aria-label", "Reduction in the reported period gap");
    text("sync-detail", "The reported gap fell from " + count(previous) + " to " + count(sample.gap) + " periods.");
  } else if (change > 0) {
    text("sync-detail", "The reported gap grew by " + count(change) + " periods.");
  } else {
    text("sync-detail", change === 0 ? "The reported gap held steady." : "Waiting for a gap comparison.");
  }
}

function renderActivity(sample) {
  const rows = [...(sample.activity ?? [])].sort((first, second) => second.at_ms - first.at_ms || second.id - first.id);
  const summaries = [rows.length ? count(rows.length) + " recent events" : "No activity observed"];
  if (sample.observation_drops > 0) summaries.push(count(sample.observation_drops) + " observations dropped");
  text("activity-summary", summaries.join(" · "));
  $("activity-list").replaceChildren(...rows.map((event) => {
    const row = element("li");
    const timestamp = element("time", time(event.at_ms));
    if (event.at_ms != null) timestamp.dateTime = new Date(event.at_ms).toISOString();
    const name = { finalized: "Finalized a period", local_dag: "Produced a DAG block" }[event.kind] ?? label(event.kind);
    const scope = [];
    if (event.period != null) scope.push("Period " + count(event.period));
    if (event.level != null) scope.push("Level " + count(event.level));
    if (event.hash != null) scope.push(short(event.hash));
    const details = element("small", scope.join(" · "));
    if (event.hash != null) details.title = event.hash;
    row.append(timestamp, element("strong", name), details);
    return row;
  }));
}

function renderDag(sample) {
  const entries = Array.isArray(sample.dag) ? sample.dag : Object.values(sample.dag ?? {});
  const byHash = new Map(entries.map((block) => [block.hash, block]));
  const summary = [byHash.size ? count(byHash.size) + " observed blocks" : "No DAG blocks observed"];
  if (sample.dag_omitted > 0) {
    const omissions = sample.dag_omitted === 1 ? " DAG window omission" : " DAG window omissions";
    summary.push(count(sample.dag_omitted) + omissions);
  }
  if (sample.dag_periods_skipped > 0) {
    const periods = sample.dag_periods_skipped === 1 ? " finalized period" : " finalized periods";
    summary.push("DAG history omitted for " + count(sample.dag_periods_skipped) + periods);
  }
  if (sample.dag_history_unavailable === true) summary.push("Finalized DAG history unavailable · retrying");
  if (sample.observation_drops > 0) summary.push(count(sample.observation_drops) + " observations dropped");
  text("dag-summary", summary.join(" · "));
  $("dag-scroll").hidden = byHash.size === 0;
  $("dag-legend").hidden = byHash.size === 0;

  const signature = JSON.stringify([sample.instance, entries]);
  if (signature === dagSignature?.key) return;
  const graph = $("dag-graph");
  const list = $("block-list");
  const focused = document.activeElement;
  const oldBlock = focused?.dataset.key;
  const focusContainer = graph.contains(focused) ? graph : list.contains(focused) ? list : null;
  const previous = sample.instance === dagSignature?.instance ? blocks : new Map();
  const carried = [...previous.keys()].filter((hash) => byHash.has(hash));
  const additions = [...byHash.keys()].filter((hash) => !previous.has(hash)).sort();
  blocks = new Map([...carried, ...additions].map((hash) => [hash, byHash.get(hash)]));
  dagSignature = { instance: sample.instance, key: signature };
  if (selectedBlock?.instance === sample.instance && blocks.has(selectedBlock.block.hash)) {
    selectedBlock.block = blocks.get(selectedBlock.block.hash);
  }
  if (blocks.size) drawGraph(graph);
  else graph.replaceChildren();
  drawBlockList(list);
  renderBlockDetails();
  if (focusContainer) restoreFocus(focusContainer, oldBlock);
}

function drawGraph(graph) {
  const grouped = new Map();
  for (const block of blocks.values()) {
    if (!grouped.has(block.level)) grouped.set(block.level, []);
    grouped.get(block.level).push(block);
  }
  const levels = [...grouped.keys()].sort((first, second) => first - second);
  const laneCount = Math.max(...[...grouped.values()].map((group) => group.length));
  const height = Math.max(210, 104 + (laneCount - 1) * 54);
  const width = Math.max(280, (levels.length - 1) * 108 + 96);
  const points = new Map();
  const guides = [];
  levels.forEach((level, index) => {
    const x = levels.length === 1 ? width / 2 : 48 + index * (width - 96) / (levels.length - 1);
    const group = grouped.get(level);
    group.forEach((block, lane) => {
      const y = 38 + lane * 54;
      points.set(block.hash, { x, y });
    });
    guides.push(
      svg("line", { x1: x, x2: x, y1: 11, y2: height - 36, class: "level-line" }),
      svg("text", { x, y: height - 14, "text-anchor": "middle" }, count(level)),
    );
  });
  const edges = [];
  const nodes = [];
  const scroll = $("dag-scroll");
  const follow = dagScrollToEnd && !graph.contains(document.activeElement);
  const selectedHash = selectedBlock?.instance === visible.instance ? selectedBlock.block.hash : undefined;
  for (const block of blocks.values()) {
    const point = points.get(block.hash);
    for (const [kind, hash] of references(block)) {
      const parent = points.get(hash);
      if (!parent || hash === block.hash) continue;
      const middle = (parent.x + point.x) / 2;
      const curve = parent.x === point.x
        ? `M${parent.x} ${parent.y} Q${parent.x + 30} ${(parent.y + point.y) / 2} ${point.x} ${point.y}`
        : `M${parent.x} ${parent.y} C${middle} ${parent.y} ${middle} ${point.y} ${point.x} ${point.y}`;
      const connected = selectedHash === block.hash || selectedHash === hash;
      edges.push(svg("path", {
        d: curve, class: kind.toLowerCase() + "-line" + (connected ? " selected-edge" : ""),
        "data-from": hash, "data-to": block.hash,
      }));
    }
    const node = svg("g", {
      class: "dag-node " + block.origin, transform: `translate(${point.x} ${point.y})`,
      tabindex: 0, role: "button", "aria-label": blockLabel(block),
      "aria-pressed": block.hash === selectedHash, "data-key": block.hash,
    });
    const mark = block.origin === "remote"
      ? svg("circle", { r: 6, class: "node-mark" })
      : svg("path", { d: "M0 -9 L9 0 L0 9 L-9 0 Z", class: "node-mark" });
    node.append(svg("title", {}, blockLabel(block)), svg("circle", { r: 13, class: "node-ring" }), mark);
    node.addEventListener("click", () => selectBlock(block.hash));
    node.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      selectBlock(block.hash);
    });
    nodes.push(node);
  }

  graph.setAttribute("viewBox", `0 0 ${width} ${height}`);
  graph.setAttribute("width", width);
  graph.setAttribute("height", height);
  graph.replaceChildren(...guides, ...edges, ...nodes);
  if (follow) scroll.scrollLeft = scroll.scrollWidth;
}

function blockLabel(block) {
  return (origins[block.origin] ?? "Origin unknown") + " · Level " + count(block.level) + " · " + short(block.hash);
}

function drawBlockList(list) {
  const ordered = [...blocks.values()].sort((first, second) => second.level - first.level);
  list.replaceChildren(...ordered.map((block) => {
    const item = element("li");
    const button = element("button");
    button.type = "button";
    button.dataset.key = block.hash;
    button.setAttribute("aria-label", blockLabel(block));
    button.setAttribute("aria-pressed", selectedBlock?.instance === visible.instance && selectedBlock.block.hash === block.hash);
    button.append(
      element("span", "Level " + count(block.level) + " · " + (origins[block.origin] ?? "Origin unknown")),
      element("span", short(block.hash)),
    );
    button.addEventListener("click", () => selectBlock(block.hash));
    item.append(button);
    return item;
  }));
}

function references(block) {
  const relation = [];
  if (block.pivot != null) relation.push(["Pivot", block.pivot]);
  for (const tip of block.tips ?? []) relation.push(["Tip", tip]);
  return relation;
}

function selectBlock(hash) {
  const block = blocks.get(hash);
  if (!block) return;
  selectedBlock = { instance: visible.instance, block };
  for (const node of document.querySelectorAll("#dag-graph [data-key], #block-list [data-key]")) {
    node.setAttribute("aria-pressed", node.dataset.key === hash);
  }
  for (const edge of $("dag-graph").querySelectorAll("[data-from]")) {
    edge.classList.toggle("selected-edge", edge.dataset.from === hash || edge.dataset.to === hash);
  }
  renderBlockDetails();
}

function renderBlockDetails() {
  $("block-facts").hidden = !selectedBlock;
  $("references").hidden = !selectedBlock;
  if (!selectedBlock) return;

  const { block, instance } = selectedBlock;
  const sameInstance = instance === visible.instance;
  const focus = $("reference-list").contains(document.activeElement) ? document.activeElement.dataset.key : undefined;
  text("block-detail", sameInstance
    ? (blocks.has(block.hash) ? (origins[block.origin] ?? "Origin unknown") : "Selected block is outside the current window.")
    : "Selected block comes from an earlier validator instance.");

  $("block-facts").replaceChildren(
    fact("DAG level", count(block.level)), fact("Author", block.author, true),
    fact("Transactions", count(block.transaction_count)), fact("Hash", block.hash, true),
  );
  const rows = references(block).map(([kind, hash]) => {
    const row = element("li", kind + " ");
    if (sameInstance && blocks.has(hash)) {
      const button = element("button", short(hash));
      button.type = "button";
      button.title = hash;
      button.dataset.key = kind + hash;
      button.setAttribute("aria-label", kind + " block " + hash);
      button.addEventListener("click", () => {
        selectBlock(hash);
        const target = matchMedia("(max-width: 650px)").matches ? $("block-list") : $("dag-graph");
        const node = [...target.querySelectorAll("[data-key]")].find((candidate) => candidate.dataset.key === hash);
        node?.focus();
      });
      row.append(button);
    } else {
      row.append(element("code", hash), " · Outside this view");
    }
    return row;
  });
  $("reference-list").replaceChildren(...rows);
  const omissions = block.omitted_tips > 0 ? count(block.omitted_tips) + " tips omitted." : "";
  text("reference-omissions", omissions || (rows.length ? "" : "No references recorded."));
  restoreFocus($("reference-list"), focus);
}

function priority(value) {
  return priorities[value] ?? "Unknown";
}

function sourceKey(trace) {
  return trace.peer == null || trace.session == null ? "" : JSON.stringify([trace.peer, trace.session]);
}

function sourceLabel(trace) {
  return short(trace.peer) + " · " + (trace.session == null ? "Session unknown" : "session " + trace.session);
}

function options(id, values, placeholder) {
  const select = $(id);
  const current = select.value;
  const items = new Map([["", placeholder], ...values]);
  if (current && !items.has(current)) {
    items.set(current, select.selectedOptions[0].textContent.replace(/ · Outside this sample$/, "") + " · Outside this sample");
  }
  const same = items.size === select.options.length && [...items].every(([value, name], index) => {
    const option = select.options[index];
    return option.value === value && option.textContent === name;
  });
  if (same) return;

  select.replaceChildren(...[...items].map(([value, name]) => new Option(name, value)));
  select.value = current;
}

function noFilter(id, value) {
  return !$(id).value || $(id).value === String(value);
}

function packetMatches(packet) {
  return noFilter("kind", packet.kind) && noFilter("version", packet.version) && noFilter("priority", packet.priority);
}

function renderPackets(newIds = new Set()) {
  const packet = visible.packets;
  $("packet-content").hidden = packet == null;
  $("packet-counters").hidden = packet == null;
  text("packet-summary", packet == null ? "Packet telemetry unavailable." : "Recent sampled paths · Select a path to inspect its handoffs.");
  if (packet == null) {
    traces = [];
    const list = $("packet-routes");
    if (list.contains(document.activeElement)) $("packets-title").focus();
    list.replaceChildren();
    renderPinned();
    return;
  }

  const allTraces = packet.traces ?? [];
  const rows = packet.rows ?? [];
  const kinds = [...new Set([...rows, ...allTraces].map((row) => row.kind))].sort();
  const versions = [...new Set([...rows, ...allTraces].map((row) => row.version))].sort((a, b) => a - b);
  options("kind", kinds.map((kind) => [kind, kind]), "All kinds");
  options("version", versions.map((version) => [String(version), "v" + version]), "All versions");
  options("priority", priorities.map((name, index) => [String(index), name]), "All priorities");
  options("peer", allTraces.filter(sourceKey).map((trace) => [sourceKey(trace), sourceLabel(trace)]), "All sampled sessions");
  priorities.forEach((name, index) => text("queue-" + name.toLowerCase(), count(packet.queue_depth?.[index])));

  const receivedRows = rows.filter(packetMatches);
  const table = $("packet-rows");
  const tableRows = receivedRows.map((row) => packetRow(row, packet.interval_ms));
  if (tableRows.length === 0) {
    const empty = element("td", "No counters for these filters.");
    empty.colSpan = 8;
    const row = element("tr");
    row.append(empty);
    tableRows.push(row);
  }
  table.replaceChildren(...tableRows);

  traces = allTraces.filter((trace) => packetMatches(trace) && noFilter("peer", sourceKey(trace))).reverse();
  options("sample", traces.map((trace) => [
    trace.id,
    trace.kind + " · " + sourceLabel(trace) + " · #" + trace.packet_id + " · " + label(trace.outcome),
  ]), "Choose a sample");
  $("sample").disabled = traces.length === 0;
  const summary = [allTraces.length
    ? count(traces.length) + " matching " + (traces.length === 1 ? "sample" : "samples") + " · " + count(allTraces.length) + " retained"
    : "No packet paths sampled"];
  if (packet.sample_limit != null) summary.push("Limit " + count(packet.sample_limit));
  if (packet.capture_drops > 0) summary.push("Capture gaps · " + count(packet.capture_drops) + " missing or truncated records");
  if (packet.capture_drops === 0) summary.push("0 capture drops");
  text("sample-summary", summary.join(" · "));
  $("pin").disabled = !selectedSample();
  renderPacketRoutes(newIds);
  renderPinned();
}

function packetRow(row, interval) {
  const item = element("tr");
  const heading = element("th", row.kind);
  heading.scope = "row";
  const rate = interval > 0 && row.received_delta != null ? count(row.received_delta * 1000 / interval) : "Unknown";
  const outcomes = Object.entries(row.outcomes ?? {}).map(([name, total]) => label(name) + " " + count(total));
  item.append(
    heading, element("td", row.version == null ? "Unknown" : "v" + row.version), element("td", priority(row.priority)),
    element("td", rate), element("td", count(row.received)), element("td", count(row.admitted)),
    element("td", count(row.outbound)), element("td", outcomes.join(" · ") || "—", "outcomes"),
  );
  return item;
}

function selectedSample() {
  return traces.find((trace) => trace.id === $("sample").value);
}

function packetRoute(trace) {
  const stages = trace.stages ?? [];
  const queue = stages.find((stage) => stage.to === "packet_queue");
  const dispatch = stages.find((stage) => stage.to === "dispatcher");
  const handler = stages.find((stage) => stage.from === "dispatcher" && stage.to.endsWith("_handler"));
  const protocolDispatch = handler && (handler.decision === "unsupported_packet"
    || (trace.kind === "PbftBlocksBundlePacket" && trace.version !== 6));
  const readerGate = stages.find((stage) => stage.to === "reader_gate");
  const queueLabel = priority(trace.priority);
  const columns = [
    { heading: "Source peer", value: sourceLabel(trace), note: trace.kind + " · v" + trace.version },
    queue && { heading: "Queue priority", value: queueLabel },
    (handler || dispatch) && {
      heading: "Dispatch / handler",
      value: protocolDispatch ? "Protocol dispatch" : handler
        ? (handler.to === "native_handler" ? dispatchHandlers[trace.kind] ?? "Native handler" : label(handler.to))
        : "Dispatch gate",
    },
    handler && !protocolDispatch && { heading: "Outcome" },
  ];
  const stop = columns.findLastIndex(Boolean);
  if (!queue) columns[0].note += " · " + queueLabel + " priority";
  if (readerGate) columns[0].note += " · Reader gate";
  columns[stop].result = decision(trace.outcome);
  if (trace.complete !== true) columns[stop].result += " · Incomplete capture";
  return { columns, stop, queue, readerGate };
}

function packetRouteButton(trace) {
  const { columns, stop, queue, readerGate } = packetRoute(trace);
  const hasGap = columns.slice(0, stop).some((column) => !column);
  const button = element("button", undefined, "packet-route");
  button.type = "button";
  button.dataset.key = trace.id;
  button.dataset.end = stop + 1;
  button.toggleAttribute("data-gap", hasGap);
  button.setAttribute("aria-label", [
    trace.kind + " · tarcap v" + trace.version + " · packet " + trace.packet_id,
    "Source peer " + trace.peer + " · session " + trace.session,
    priority(trace.priority) + (queue ? " queue priority" : " priority"),
    readerGate ? "Reader gate" : null,
    columns[2]?.value,
    columns[stop].result,
  ].filter(Boolean).join(" · "));
  button.title = "Source peer " + trace.peer + " · session " + trace.session + " · packet " + trace.packet_id;
  for (const column of columns) {
    const cell = element("span", undefined, column ? "flow-step" : "flow-unused");
    cell.setAttribute("aria-hidden", "true");
    if (column) {
      cell.append(element("small", column.heading, "flow-caption"));
      if (column.value) cell.append(element("strong", column.value));
      if (column.note) cell.append(element("small", column.note));
      if (column.result) cell.append(element("span", column.result, "flow-result"));
    }
    button.append(cell);
  }
  const marker = element("span", undefined, "flow-marker");
  marker.setAttribute("aria-hidden", "true");
  marker.addEventListener("animationend", () => delete button.dataset.moving);
  button.append(marker);
  button.addEventListener("click", () => pinTrace(trace, button));
  return button;
}

function settlePacketRoutes() {
  for (const route of $("packet-routes").querySelectorAll("[data-moving]")) delete route.dataset.moving;
}

function renderPacketRoutes(newIds) {
  const list = $("packet-routes");
  const ids = new Set(traces.map((trace) => trace.id));
  const items = new Map([...list.children].map((item) => [item.firstChild.dataset.key, item]));
  const focus = list.contains(document.activeElement) ? document.activeElement.dataset.key : undefined;
  for (const [id, item] of items) {
    if (!ids.has(id)) item.remove();
  }
  let next = null;
  for (let index = traces.length - 1; index >= 0; index--) {
    const trace = traces[index];
    let item = items.get(trace.id);
    if (!item) {
      item = element("li");
      const button = packetRouteButton(trace);
      if (newIds.has(trace.id) && !reducedMotion.matches && !button.hasAttribute("data-gap")) button.dataset.moving = "";
      item.append(button);
      list.insertBefore(item, next);
    }
    item.firstChild.setAttribute("aria-pressed", selectedTrace?.trace.id === trace.id);
    next = item;
  }
  if (focus !== undefined && !ids.has(focus)) list.focus({ preventScroll: true });
  $("flow-empty").hidden = traces.length > 0;
}

function duration(value) {
  return value == null ? "Unknown" : count(value) + " µs";
}

function stageType(stage) {
  if (stage.from === "packet_queue" && stage.to === "scheduler") return "Queue wait";
  if (stage.from === "scheduler" && stage.to === "dispatcher") return "Dispatch";
  return label(stage.to);
}

function renderPinned() {
  const trace = selectedTrace?.trace;
  $("unpin").hidden = !trace;
  $("trace-content").hidden = !trace;
  if (!trace) {
    text("trace-status", "Pin a packet sample to inspect its handoffs.");
    return;
  }

  const sameInstance = selectedTrace.instance === visible.instance;
  const retained = sameInstance && visible.packets?.traces?.some((path) => path.id === trace.id);
  const summary = [trace.complete === true ? "Pinned sample" : "Pinned sample · Incomplete capture"];
  if (!sameInstance) summary.push("Earlier validator instance");
  else if (!retained) summary.push("Outside the current sample window");
  text("trace-status", summary.join(" · "));

  if ($("trace-content").dataset.trace === trace.id) return;
  $("trace-content").dataset.trace = trace.id;
  $("trace-facts").replaceChildren(
    fact("Packet", trace.kind), fact("Immediate source peer", trace.peer, true),
    fact("Source session", trace.session), fact("Packet ID", trace.packet_id), fact("Outcome", label(trace.outcome)),
    fact("Capability", trace.version == null ? "Unknown" : "tarcap v" + trace.version), fact("Queue priority", priority(trace.priority)),
  );
  renderWaterfall(trace);
}

function renderWaterfall(trace) {
  const stages = trace.stages ?? [];
  const end = stages.length ? Math.max(...stages.map((stage) => stage.end_us)) : null;
  text("trace-duration", end == null ? "No captured stage times" : "Last handoff at " + duration(end));
  const waterfall = $("waterfall");
  waterfall.replaceChildren();
  const depths = [];
  stages.forEach((stage, index) => {
    const parent = Number.isInteger(stage.parent) && stage.parent >= 0 && stage.parent < index ? stage.parent : null;
    depths[index] = parent == null ? 0 : depths[parent] + 1;
    const name = stageType(stage);
    const elapsed = Math.max(0, stage.end_us - stage.start_us);
    const row = element("button", undefined, "stage" + (name === "Queue wait" ? " wait" : ""));
    row.type = "button";
    row.setAttribute("aria-pressed", index === activeStage);
    const nesting = parent == null ? "" : "Nested in " + stageType(stages[parent]) + " · ";
    row.setAttribute("aria-label", nesting + name + " · " + decision(stage.decision) + " · " + duration(elapsed));
    const caption = element("span", undefined, "stage-name");
    if (parent != null) {
      const indent = element("span", "└ ".padStart(Math.min(depths[index] - 1, 5) * 2 + 2, " "));
      indent.setAttribute("aria-hidden", "true");
      caption.append(indent);
    }
    caption.append(name);
    const x = end > 0 ? stage.start_us * 1000 / end : 0;
    const width = end > 0 ? elapsed * 1000 / end : 0;
    const track = svg("svg", { viewBox: "0 0 1000 12", preserveAspectRatio: "none", "aria-hidden": "true" });
    track.append(width > 0
      ? svg("rect", { x, y: 0, width, height: 12 })
      : svg("line", { x1: x, x2: x, y1: 0, y2: 12, class: "instant" }));
    row.append(caption, track, element("span", duration(elapsed), "stage-duration"));
    row.addEventListener("click", () => setStage(stages, index));
    row.addEventListener("keydown", (event) => {
      const direction = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
      if (!direction) return;
      event.preventDefault();
      const next = (index + direction + stages.length) % stages.length;
      setStage(stages, next);
      waterfall.children[next].focus();
    });
    waterfall.append(row);
  });
  setStage(stages, activeStage);
}

function setStage(stages, index) {
  activeStage = index;
  const detail = $("stage-facts");
  const stage = stages[index];
  detail.hidden = !stage;
  if (!stage) return;

  [...$("waterfall").children].forEach((button, position) => button.setAttribute("aria-pressed", position === index));
  const parent = stages[stage.parent];
  const fields = [
    fact("From", label(stage.from)), fact("To", label(stage.to)), fact("Decision", decision(stage.decision)),
    fact("Start offset", duration(stage.start_us)), fact("End offset", duration(stage.end_us)),
    fact(stageType(stage) === "Queue wait" ? "Queue wait" : "Duration", duration(Math.max(0, stage.end_us - stage.start_us))),
  ];
  if (stage.outbound) {
    fields.push(fact("Outbound packet", stage.outbound.kind), fact("Destination peer", stage.outbound.peer, true),
      fact("Destination session", stage.outbound.session));
  }
  if (parent) fields.push(fact("Parent handoff", label(parent.from) + " → " + label(parent.to), true));
  detail.replaceChildren(...fields);
}

function renderView(sample, allowMotion = true) {
  if (visible?.instance === sample.instance && visible.sequence === sample.sequence) return;
  const sameInstance = visible?.instance === sample.instance;
  if (visible?.instance === sample.instance && sample.sequence > visible.sequence + 1) {
    viewGap += sample.sequence - visible.sequence - 1;
  } else if (visible?.instance !== sample.instance) {
    viewGap = 0;
  }
  if (!allowMotion || !sameInstance) settlePacketRoutes();
  if (!sameInstance) retainedTraceIds = undefined;
  const newIds = new Set();
  if (sample.packets) {
    const ids = new Set((sample.packets.traces ?? []).map((trace) => trace.id));
    if (allowMotion && retainedTraceIds) {
      for (const id of ids) {
        if (!retainedTraceIds.has(id)) newIds.add(id);
      }
    }
    retainedTraceIds = ids;
  }
  visible = sample;
  renderDag(sample);
  renderPackets(newIds);
}

function refreshControls() {
  $("pause").disabled = !latest;
  $("pause").setAttribute("aria-pressed", paused);
  $("packet-routes").toggleAttribute("data-paused", paused);
  text("pause", paused ? "Resume views" : "Pause views");
  $("step").disabled = !paused || pending.length === 0;
  const messages = [];
  if (paused && visible) messages.push("DAG and packet views paused at sample " + count(visible.sequence));
  if (viewGap > 0) messages.push(count(viewGap) + " dashboard updates skipped between displayed samples");
  $("view-status").hidden = messages.length === 0;
  text("view-status", messages.join(" · "));
}

function receive(sample, age, requestedAt) {
  if (sample.schema !== 1 || typeof sample.instance !== "string" || !Number.isSafeInteger(sample.sequence)) {
    throw new Error("Unsupported dashboard snapshot");
  }
  if (latest?.instance === sample.instance && sample.sequence <= latest.sequence) return;

  latest = sample;
  const ageMs = age !== null && /^\d+$/.test(age) ? Number(age) : NaN;
  // The request start includes all transit time without comparing wall clocks.
  freshUntil = requestedAt + staleAfterMs - ageMs;
  renderHealth(sample);
  renderActivity(sample);
  if (paused) {
    if (pending[0] && pending[0].instance !== sample.instance) pending.length = 0;
    pending.push(sample);
    if (pending.length > pendingLimit) pending.shift();
  } else {
    renderView(sample);
  }
  refreshStatus();
  refreshControls();
}

async function poll() {
  if (polling) return;
  polling = true;
  const request = new AbortController();
  const timeout = setTimeout(() => request.abort(), 2500);
  try {
    const requestedAt = performance.now();
    const response = await fetch("/snapshot.json", { cache: "no-store", signal: request.signal });
    if (response.status === 503 && !latest) {
      text("freshness", "Waiting for first sample");
      text("state-detail", "Waiting for validator observations.");
      return;
    }
    if (!response.ok) throw new Error("Snapshot request failed");
    receive(await response.json(), response.headers.get("X-Rustaxa-Snapshot-Age-Ms"), requestedAt);
  } catch (_) {
    if (!latest) {
      text("freshness", "Snapshot unavailable");
      text("state-detail", "The dashboard has yet to receive a validator sample.");
    }
  } finally {
    clearTimeout(timeout);
    polling = false;
    refreshStatus();
  }
}

$("dag-scroll").addEventListener("scroll", () => {
  const plot = $("dag-scroll");
  dagScrollToEnd = plot.scrollWidth - plot.clientWidth - plot.scrollLeft < 4;
});
$("pause").addEventListener("click", () => {
  paused = !paused;
  if (!paused) {
    pending.length = 0;
    renderView(latest, false);
  }
  refreshControls();
});
$("step").addEventListener("click", () => {
  if (pending.length === 0) return;
  renderView(pending.shift(), false);
  refreshControls();
});
for (const filter of ["kind", "version", "priority", "peer"]) {
  $(filter).addEventListener("change", () => renderPackets());
}
$("sample").addEventListener("change", () => { $("pin").disabled = !selectedSample(); });
function pinTrace(trace, source) {
  if (!trace) return;
  selectedTrace = { instance: visible.instance, trace, source };
  activeStage = 0;
  delete $("trace-content").dataset.trace;
  renderPacketRoutes(new Set());
  renderPinned();
  ($("waterfall").firstElementChild ?? $("unpin")).focus();
}
$("pin").addEventListener("click", () => pinTrace(selectedSample(), $("sample")));
$("unpin").addEventListener("click", () => {
  const source = selectedTrace?.source;
  selectedTrace = undefined;
  delete $("trace-content").dataset.trace;
  renderPacketRoutes(new Set());
  renderPinned();
  if (source?.isConnected && !source.disabled && !source.closest("[hidden]")) source.focus();
  else if (!$("sample").disabled && !$("packet-counters").hidden) $("sample").focus();
  else $("packets-title").focus();
});
reducedMotion.addEventListener("change", () => {
  if (reducedMotion.matches) settlePacketRoutes();
});

poll();
setInterval(poll, 1000);
document.addEventListener("visibilitychange", refreshStatus);
