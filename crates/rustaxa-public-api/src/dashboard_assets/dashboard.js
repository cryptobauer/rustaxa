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
let currentInstance;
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
const chainViews = [];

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

  const finalized = periodKey(sample.finalized_period);
  $("finalized").hidden = finalized !== null;
  text("finalized", count(sample.finalized_period));
  $("finalized-link").hidden = finalized === null;
  $("finalized-link").dataset.period = finalized ?? "";
  $("finalized-link").setAttribute("aria-label", "Inspect finalized period " + count(sample.finalized_period));
  text("finalized-link", count(sample.finalized_period));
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
  const events = $("activity-list");
  const focus = events.contains(document.activeElement) ? document.activeElement.dataset.key : undefined;
  events.replaceChildren(...rows.map((event) => {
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
    const period = periodKey(event.period);
    const title = element("strong", name);
    if (event.kind === "finalized" && period !== null) {
      const link = chainLink(name, { kind: "period", period }, undefined, "activity-list", sample.instance);
      link.dataset.key = JSON.stringify([sample.instance, event.id]);
      title.replaceChildren(link);
    }
    row.append(timestamp, title, details);
    return row;
  }));
  restoreFocus(events, focus);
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
  const follow = dagScrollToEnd && !$("chain-detail").open && !graph.contains(document.activeElement);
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
  $("block-chain-link").hidden = !selectedBlock || selectedBlock.instance !== visible.instance;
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

function packetKinds(rows, traces, compareReceived) {
  const byKind = new Map(traces.map(({ kind }) => [kind, 0]));
  for (const { kind, received } of rows) {
    byKind.set(kind, (byKind.get(kind) ?? 0) + (received ?? 0));
  }
  const kinds = [...byKind].map(([kind, received]) => ({ kind, received }));
  return kinds.sort(compareReceived).map(({ kind }) => [kind, kind]);
}

function packetRate(received, interval) {
  return interval > 0 && received != null ? count(received * 1000 / interval) : "Unknown";
}

function aggregatePacketRate(rows, interval) {
  const delta = rows.length > 0 && rows.every(({ received_delta }) => received_delta != null)
    ? rows.reduce((total, row) => total + row.received_delta, 0) : null;
  return packetRate(delta, interval);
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
  const sort = $("packet-sort").value;
  const direction = sort === "ascending" ? 1 : -1;
  const compareReceived = (first, second) => direction * ((first.received ?? 0) - (second.received ?? 0))
    || first.kind.localeCompare(second.kind);
  const versions = [...new Set([...rows, ...allTraces].map((row) => row.version))].sort((a, b) => a - b);
  // Keep the native picker stable while the operator selects a kind.
  if (document.activeElement !== $("kind")) {
    options("kind", packetKinds(rows, allTraces, compareReceived), "All kinds");
  }
  options("version", versions.map((version) => [String(version), "v" + version]), "All versions");
  options("priority", priorities.map((name, index) => [String(index), name]), "All priorities");
  options("peer", allTraces.filter(sourceKey).map((trace) => [sourceKey(trace), sourceLabel(trace)]), "All sampled sessions");
  text("packet-rate", aggregatePacketRate(rows, packet.interval_ms));
  priorities.forEach((name, index) => {
    const lane = name.toLowerCase();
    text("queue-" + lane, count(packet.queue_depth?.[index]));
    const laneRows = rows.filter((row) => row.priority === index);
    text("queue-rate-" + lane, aggregatePacketRate(laneRows, packet.interval_ms));
  });

  const hasTraffic = rows.some((row) => row.received > 0 || row.outbound > 0);
  $("counter-status").hidden = hasTraffic || rows.length === 0;
  text("counter-status", visible.peer_count === 0
    ? "No tarcap traffic observed since startup. No peers connected."
    : "No tarcap traffic observed since startup.");

  const matchingRows = rows.filter(packetMatches);
  matchingRows.sort((first, second) => compareReceived(first, second) || first.version - second.version);
  $("received-heading").setAttribute("aria-sort", sort);
  const table = $("packet-rows");
  const tableRows = matchingRows.map((row) => packetRow(row, packet.interval_ms));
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
  const rate = packetRate(row.received_delta, interval);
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

  const key = JSON.stringify([selectedTrace.instance, trace.id]);
  if ($("trace-content").dataset.trace === key) return;
  $("trace-content").dataset.trace = key;
  $("trace-facts").replaceChildren(
    fact("Packet", trace.kind), fact("Immediate source peer", trace.peer, true),
    fact("Source session", trace.session), fact("Packet ID", trace.packet_id), fact("Outcome", label(trace.outcome)),
    fact("Capability", trace.version == null ? "Unknown" : "tarcap v" + trace.version), fact("Queue priority", priority(trace.priority)),
  );
  renderTraceReferences(trace);
  renderWaterfall(trace);
}

function renderTraceReferences(trace) {
  const rows = [];
  for (const reference of trace.references ?? []) {
    let caption;
    let target;
    switch (reference.kind) {
      case "dag":
        caption = "DAG block";
        target = { kind: "dag", hash: reference.hash };
        break;
      case "transaction":
        caption = "Transaction";
        target = { kind: "transaction", hash: reference.hash };
        break;
      case "pbft":
        caption = "Observed PBFT block · Period " + reference.period;
        target = { kind: "period", period: reference.period, target: reference.hash };
        break;
      default:
        continue;
    }
    rows.push(objectRow(caption, [
      chainLink(reference.hash, target, caption + " " + reference.hash, undefined, selectedTrace.instance),
    ]));
  }
  $("trace-reference-list").replaceChildren(...rows);
  const omitted = trace.references_omitted ?? 0;
  $("trace-references").hidden = !rows.length && omitted === 0;
  $("trace-reference-omissions").hidden = omitted === 0;
  text("trace-reference-omissions", count(omitted) + (omitted === 1 ? " additional reference omitted." : " additional references omitted."));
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

function receive(sample, age, requestedAt, instanceAtRequest = currentInstance) {
  if (sample.schema !== 1 || typeof sample.instance !== "string" || !Number.isSafeInteger(sample.sequence)) {
    throw new Error("Unsupported dashboard snapshot");
  }
  // A detail response can identify a replacement while an older poll is still in flight.
  if (instanceAtRequest !== currentInstance && sample.instance !== currentInstance) return;
  if (latest?.instance === sample.instance && sample.sequence <= latest.sequence) return;

  currentInstance = sample.instance;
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
  if (chainViews.length && chainViews[0].instance !== currentInstance) invalidateChainViews();
}

async function poll() {
  if (polling) return;
  polling = true;
  const request = new AbortController();
  const timeout = setTimeout(() => request.abort(), 2500);
  try {
    const requestedAt = performance.now();
    const instanceAtRequest = currentInstance;
    const response = await fetch("/snapshot.json", { cache: "no-store", signal: request.signal });
    if (response.status === 503 && !latest) {
      text("freshness", "Waiting for first sample");
      text("state-detail", "Waiting for validator observations.");
      return;
    }
    if (!response.ok) throw new Error("Snapshot request failed");
    receive(await response.json(), response.headers.get("X-Rustaxa-Snapshot-Age-Ms"), requestedAt, instanceAtRequest);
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

const detailPageSize = 25;
const instanceHeader = "X-Rustaxa-Instance";

function periodKey(value) {
  if (typeof value === "number" && (!Number.isSafeInteger(value) || value < 0)) return null;
  return /^\d+$/.test(String(value)) ? String(value) : null;
}

function chainLink(caption, target, accessibleLabel, fallback, instance = selectedView()?.instance) {
  const link = element("a", caption, "object-link");
  link.href = "#chain-detail";
  if (accessibleLabel) link.setAttribute("aria-label", accessibleLabel);
  link.addEventListener("click", (event) => {
    event.preventDefault();
    openChainView(target, link, fallback, instance);
  });
  return link;
}

function nodeFact(name, node, wide = false) {
  const field = fact(name, "", wide);
  field.lastChild.append(node);
  return field;
}

function appendFacts(parent, ...fields) {
  const facts = element("dl", undefined, "facts");
  facts.append(...fields);
  parent.append(facts);
}

function objectRow(name, children) {
  const item = element("li");
  item.append(element("span", name, "object-label"), ...children);
  return item;
}

function appendObjects(parent, items, emptyLabel, renderItem) {
  if (!items.length) {
    parent.append(element("p", emptyLabel, "muted"));
    return;
  }
  const list = element("ul", undefined, "object-list");
  list.append(...items.map(renderItem));
  parent.append(list);
}

function action(name, run) {
  const button = element("button", name);
  button.type = "button";
  button.addEventListener("click", run);
  return button;
}

function selectedView() {
  return chainViews.at(-1);
}

function updateChainHeader() {
  text("chain-back", chainViews.length > 1 ? "Back" : "Close");
  text("chain-context", chainViews.length > 1 ? chainViews.at(-2).title.textContent : "");
}

function invalidateChainViews() {
  for (const view of chainViews.splice(0)) {
    for (const cancel of view.pending) cancel();
    view.panel.remove();
  }
  $("chain-detail").close();
  text("chain-notice", "Validator restarted. Select an object from the current overview.");
  $("pause").focus();
}

function checkChainInstance(view, response) {
  const servingInstance = response.headers.get(instanceHeader);
  if (!servingInstance) throw new Error("Missing dashboard instance");
  if (servingInstance === view.instance) return true;
  currentInstance = servingInstance;
  invalidateChainViews();
  return false;
}

function openChainView(target, source, fallback, instance) {
  const parent = selectedView();
  if (instance !== currentInstance || (parent && parent.instance !== instance)) {
    invalidateChainViews();
    return;
  }
  text("chain-notice", "");
  const dialog = $("chain-detail");
  const names = {
    dag: "DAG block",
    period: (target.target ? "Observed PBFT block · Period " : "Finalized period ") + target.period,
    transaction: "Transaction and receipt",
    trace: "Execution call tree",
    state: "Transaction state changes",
    balance: "Native balance",
  };
  const panel = element("section", undefined, "chain-view");
  const title = element("h2", names[target.kind]);
  title.tabIndex = -1;
  panel.append(title);
  const view = { panel, title, source, fallback, instance, pending: new Set() };
  if (parent) {
    for (const cancel of parent.pending) cancel();
    parent.panel.hidden = true;
  }
  chainViews.push(view);
  $("chain-views").append(panel);
  if (!dialog.open) dialog.showModal();
  updateChainHeader();
  title.focus();
  if (target.hash) panel.append(element("code", target.hash, "object-key"));
  if (target.target) {
    panel.append(element("p", "Observed PBFT hash", "muted"), element("code", target.target, "object-key"));
  }
  if (target.address) panel.append(element("code", target.address, "object-key"));
  renderChainRead(view, target);
}

function leaveChainView() {
  const outgoing = chainViews.pop();
  if (!outgoing) return;
  for (const cancel of outgoing.pending) cancel();
  outgoing.panel.remove();
  const parent = selectedView();
  if (parent) {
    parent.panel.hidden = false;
    updateChainHeader();
  } else {
    $("chain-detail").close();
  }
  const source = outgoing.source;
  if (source.isConnected && !source.closest("[hidden]")) {
    source.focus({ preventScroll: true });
  } else if (outgoing.fallback === "activity-list") {
    restoreFocus($("activity-list"), source.dataset.key);
  } else {
    (parent?.title ?? $(outgoing.fallback ?? "packets-title")).focus({ preventScroll: true });
  }
}

function renderChainRead(view, target) {
  const prefix = "/detail/";
  const hash = target.hash && encodeURIComponent(target.hash);
  const period = target.period && encodeURIComponent(target.period);
  switch (target.kind) {
    case "dag":
      detailRead(view, view.panel, prefix + "dag/" + hash, { render: renderDagRead, paged: true, recheck: (data) => data.period == null })();
      break;
    case "period": {
      const canonicalPath = prefix + "period/" + period;
      const path = target.target ? canonicalPath + "?target=" + encodeURIComponent(target.target) : canonicalPath;
      detailRead(view, view.panel, path, { render: renderPeriodRead, canonicalPath })();
      break;
    }
    case "transaction":
      detailRead(view, view.panel, prefix + "transaction/" + hash, { render: renderTransactionRead, paged: true })();
      break;
    case "trace":
    case "state":
      replayRead(view, target.kind, target.key);
      break;
    case "balance":
      detailRead(view, view.panel, prefix + "balance/" + period + "/" + encodeURIComponent(target.address), {
        render: renderBalanceRead,
        showUnavailableData: true,
        unavailable: "The after-state for this period is unavailable.",
      })();
      break;
  }
}

function detailRead(view, parent, path, options) {
  const feedback = element("p", undefined, "detail-status muted");
  feedback.setAttribute("role", "status");
  const content = element("div", undefined, "detail-content");
  const controls = element("div", undefined, "detail-controls");
  const offsets = [0];
  let page = 0;
  let nextOffset = null;
  let activeRequest;
  let retryRead;

  const retry = action("Check again", () => retryRead());
  const previous = action("Previous page", () => load(page - 1, offsets[page - 1]));
  const next = action("Next page", () => load(page + 1, nextOffset));
  const pageLabel = element("span", undefined, "muted");
  retry.hidden = true;
  controls.append(retry, previous, pageLabel, next);
  parent.append(feedback, content, controls);
  updatePaging();

  function updatePaging() {
    previous.hidden = page === 0;
    next.hidden = nextOffset == null;
    pageLabel.hidden = previous.hidden && next.hidden;
    pageLabel.textContent = "Page " + (page + 1);
  }

  function report(message, canRetry) {
    const focused = document.activeElement;
    feedback.textContent = message;
    feedback.hidden = message === "";
    retry.hidden = !canRetry;
    updatePaging();
    if (controls.contains(focused) && focused.hidden) {
      view.title.focus({ preventScroll: true });
    }
  }

  async function load(requestedPage, offset) {
    if (activeRequest || selectedView() !== view) return;
    const request = new AbortController();
    activeRequest = request;
    retryRead = () => load(requestedPage, offset);
    const cancel = () => {
      activeRequest = undefined;
      request.abort();
      view.pending.delete(cancel);
      report("Request interrupted. Check again to continue.", true);
    };
    view.pending.add(cancel);
    const timeout = setTimeout(() => request.abort(), 8000);
    feedback.textContent = "Loading chain details…";
    feedback.hidden = false;
    content.setAttribute("aria-busy", "true");
    const url = options.paged ? path + "?offset=" + offset + "&limit=" + detailPageSize : path;
    try {
      const response = await fetch(url, {
        cache: "no-store", signal: request.signal, headers: { [instanceHeader]: view.instance },
      });
      if (activeRequest !== request || selectedView() !== view) return;
      if (!checkChainInstance(view, response)) return;
      const { status, data } = await response.json();
      if (activeRequest !== request || selectedView() !== view) return;
      const partial = status === "unavailable" && options.showUnavailableData;
      if ((status === "available" || partial) && data != null) {
        const wasPage = requestedPage !== page;
        offsets[requestedPage] = offset;
        page = requestedPage;
        nextOffset = data.next_offset ?? null;
        content.replaceChildren();
        options.render(content, data, view, options);
        report(partial ? options.unavailable : "", partial || options.recheck?.(data) === true);
        if (wasPage) {
          const heading = content.querySelector("h4") ?? view.title;
          heading.tabIndex = -1;
          heading.focus();
        }
      } else {
        if (status === "mismatch") {
          appendFacts(content, fact("Canonical PBFT hash", data?.canonical_hash, true));
        }
        const messages = {
          pending: "This object is pending. Check again after the validator advances.",
          unknown: "The validator has no record for this identifier.",
          unavailable: options.unavailable ?? "The validator could not read this history.",
          mismatch: "The observed PBFT hash differs from the canonical PBFT hash for this period.",
          busy: "The validator is busy with other detail requests.",
          error: "The validator could not complete the detail request.",
          invalid: "The validator rejected the detail request.",
          too_large: "The detail response exceeds the validator's size limit.",
        };
        report(messages[status] ?? "The detail response is unavailable.",
          ["pending", "unknown", "unavailable", "busy", "error"].includes(status));
      }
    } catch (_) {
      if (activeRequest === request) report("Could not load chain details. Check again to retry.", true);
    } finally {
      clearTimeout(timeout);
      view.pending.delete(cancel);
      if (activeRequest === request) activeRequest = undefined;
      if (!activeRequest) content.removeAttribute("aria-busy");
    }
  }

  return () => load(0, 0);
}

function renderDagRead(parent, data) {
  const period = periodKey(data.period);
  appendFacts(parent,
    fact("Author", data.author, true), fact("Timestamp", blockTime(data.timestamp)),
    fact("DAG level", data.level),
    period === null ? fact("Finalized period", "Pending") : nodeFact("Finalized period",
      chainLink("Period " + period, { kind: "period", period })),
    fact("Schedule position", data.position ?? "Pending"),
  );
  const metadata = detailDisclosure(parent, "DAG references");
  appendFacts(metadata, fact("DAG pivot", data.pivot, true));
  appendObjects(metadata, data.tips ?? [], "No tips recorded.", (tip) =>
    objectRow("Tip", [chainLink(tip, { kind: "dag", hash: tip })]));
  if (data.omitted_tips > 0) metadata.append(element("p", data.omitted_tips + " tips omitted.", "muted"));
  parent.append(element("h4", "DAG transaction order"),
    element("p", "These transactions appear in this DAG block. A receipt shows where a transaction executed.", "muted"));
  appendObjects(parent, data.items, "This block has no transactions.", (item) => transactionRow(item, false));
}

function blockTime(seconds) {
  if (seconds == null) return "Unknown";
  const date = new Date(Number(seconds) * 1000);
  return Number.isNaN(date.getTime()) ? seconds + " UNIX seconds" : date.toISOString().replace("T", " ").replace(".000Z", " UTC");
}

function detailDisclosure(parent, name) {
  const details = element("details", undefined, "chain-section");
  details.append(element("summary", name));
  parent.append(details);
  return details;
}

function readDisclosure(parent, view, name, path, render, unavailable) {
  const details = detailDisclosure(parent, name);
  const load = detailRead(view, details, path, { render, unavailable, paged: true });
  const handle = () => {
    if (!details.open) return;
    details.removeEventListener("toggle", handle);
    load();
  };
  details.addEventListener("toggle", handle);
}

function renderPeriodRead(parent, data, view, { canonicalPath }) {
  view.title.textContent = "Finalized period " + data.period;
  appendFacts(parent, fact("Proposer", data.proposer, true), fact("Timestamp", blockTime(data.timestamp)));
  const metadata = detailDisclosure(parent, "PBFT block identifiers");
  appendFacts(metadata, fact("PBFT block hash", data.hash, true), fact("Previous PBFT hash", data.previous_hash, true),
    fact("DAG pivot", data.pivot, true), fact("DAG order hash", data.order_hash, true));
  readDisclosure(parent, view, "Finalized DAG order", canonicalPath + "/dag", renderPeriodDag);
  readDisclosure(parent, view, "Finalized execution", canonicalPath + "/execution", renderExecution);
  readDisclosure(parent, view, "Certificate", canonicalPath + "/certificate", renderCertificate, "Certificate details unavailable.");
}

function renderPeriodDag(parent, data) {
  parent.append(element("h4", "DAG schedule"));
  appendObjects(parent, data.items, "No DAG blocks in this period.", (item) =>
    objectRow("Schedule position " + item.index, [chainLink(item.hash, { kind: "dag", hash: item.hash })]));
}

function transactionRow(item, execution) {
  const position = (execution ? "Execution index " : "Inclusion index ") + item.index;
  const caption = execution && item.system ? position + " · System transaction" : position;
  return objectRow(caption, [chainLink(item.hash, { kind: "transaction", hash: item.hash })]);
}

function renderExecution(parent, data) {
  appendFacts(parent, fact("Execution block number", data.number), fact("Execution-block hash", data.hash, true),
    fact("Block gas used", data.gas_used));
  parent.append(element("h4", "Execution transaction order"));
  appendObjects(parent, data.items, "No transactions executed in this period.", (item) => transactionRow(item, true));
}

function renderCertificate(parent, data) {
  appendFacts(parent, fact("Certified period", data.period), fact("Round", data.round),
    fact("Step", data.step), fact("Recorded vote count", data.vote_count), fact("Certified PBFT hash", data.hash, true));
  parent.append(element("h4", "Recorded voters"));
  appendObjects(parent, data.items, "No votes on this page.", (vote) =>
    objectRow("Vote index " + vote.index, [element("code", vote.voter ?? "Voter unavailable")]));
}

function exactTara(value, showSign = false) {
  if (value == null) return "Unavailable";
  const integer = BigInt(value);
  const unit = 10n ** 18n;
  const magnitude = integer < 0n ? -integer : integer;
  const fraction = (magnitude % unit).toString().padStart(18, "0").replace(/0+$/, "");
  const sign = integer < 0n ? "-" : showSign && integer > 0n ? "+" : "";
  return sign + (magnitude / unit) + (fraction ? "." + fraction : "") + " TARA";
}

function renderTransactionRead(parent, data, view) {
  const period = periodKey(data.period);
  const receiptStatus = data.success === true ? "Success" : data.success === false ? "Failed" : "Unavailable";
  appendFacts(parent,
    fact("Receipt result", receiptStatus), fact("Gas used", data.gas_used), fact("Execution index", data.index),
    fact("Sender", data.from, true), fact("Destination", data.to ?? "Contract creation", true),
    fact("Requested value", exactTara(data.value_wei)), fact("Selector", data.selector ?? "None"),
    fact("Transaction type", data.system ? "System transaction" : "User transaction"),
    fact("Execution-block hash", data.block_hash, true),
  );
  if (period !== null) {
    appendFacts(parent, nodeFact("Finalized period", chainLink("Period " + period, { kind: "period", period })),
      ...(data.contract_address ? [fact("Created address", data.contract_address, true)] : []));
    const addresses = new Map();
    for (const [role, address] of [["Sender", data.from], ["Destination", data.to], ["Created contract", data.contract_address]]) {
      if (address == null) continue;
      if (addresses.has(address)) addresses.get(address).push(role.toLowerCase());
      else addresses.set(address, [role]);
    }
    const balances = detailDisclosure(parent, "Compare native balance");
    appendObjects(balances, [...addresses], "No addresses recorded.", ([address, roles]) =>
      objectRow(roles.join(" and "), [chainLink(address, { kind: "balance", period, address })]));
  }
  renderReplayActions(parent, data, view);
  parent.append(element("h4", "Receipt logs"),
    element("p", "The emitting contracts supply the topics and event data.", "muted"));
  appendObjects(parent, data.items, data.success == null ? "Receipt logs unavailable." : "No receipt logs.",
    (log) => renderLog(log, period));
}

const replayResponseLimit = 256 * 1024;
const replayFrameLimit = 192;
const replayStateRowLimit = 512;
const replayMessages = {
  complete: "Replay complete.",
  truncated: "Replay truncated. Some diagnostic data was omitted.",
  busy: "Replay busy. Another diagnostic request is running.",
  cancelled: "Replay cancelled.",
  unavailable: "Replay unavailable. The validator could not read the required history.",
  unsupported: "Replay unsupported for this transaction.",
  failed: "Replay failed. The validator could not complete this request.",
};

function isReplayHash(value) {
  return typeof value === "string" && /^0x[0-9a-f]{64}$/.test(value);
}

function isReplayAddress(value) {
  return typeof value === "string" && /^0x[0-9a-f]{40}$/.test(value);
}

function isReplayQuantity(value) {
  return typeof value === "string" && /^(0|[1-9][0-9]{0,154})$/.test(value);
}

function isReplayCount(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function renderReplayActions(parent, data, view) {
  parent.append(element("h4", "Execution diagnostics"));
  const key = { block_hash: data.block_hash, transaction_hash: data.hash, index: data.index };
  if (!isReplayHash(key.block_hash) || !isReplayHash(key.transaction_hash) ||
      !isReplayQuantity(key.index) || Number(key.index) > 0xffffffff) {
    parent.append(element("p", "Replay unavailable. The receipt has no valid execution location.", "muted"));
    return;
  }
  const controls = element("div", undefined, "detail-controls");
  for (const [kind, caption] of [["trace", "Trace execution"], ["state", "State changes"]]) {
    const button = action(caption, () => openChainView({ kind, key }, button, undefined, view.instance));
    controls.append(button);
  }
  parent.append(controls);
}

async function readReplayJson(response) {
  const reader = response.body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let total = 0;
  let json = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return JSON.parse(json + decoder.decode());
      total += value.byteLength;
      if (total > replayResponseLimit) throw new Error("Replay response too large");
      json += decoder.decode(value, { stream: true });
    }
  } catch (error) {
    void reader.cancel().catch(() => {});
    throw error;
  }
}

function replayRead(view, kind, key) {
  appendFacts(view.panel, fact("Transaction hash", key.transaction_hash, true),
    fact("Execution index", key.index), fact("Execution-block hash", key.block_hash, true));

  const feedback = element("p", undefined, "detail-status muted");
  feedback.setAttribute("role", "status");
  const controls = element("div", undefined, "detail-controls");
  const content = element("div", undefined, "detail-content");
  let activeRequest;
  const retry = action("Check again", load);
  const stop = action("Cancel replay", () => activeRequest?.());
  controls.append(stop, retry);
  view.panel.append(feedback, controls, content);
  load();

  function report(message, canRetry, running = false) {
    const focused = document.activeElement;
    feedback.textContent = message;
    stop.hidden = !running;
    retry.hidden = !canRetry;
    if (running) content.setAttribute("aria-busy", "true");
    else content.removeAttribute("aria-busy");
    if (controls.contains(focused) && focused.hidden) {
      const target = running ? stop : canRetry ? retry : view.title;
      target.focus({ preventScroll: true });
    }
  }

  async function load() {
    if (activeRequest || selectedView() !== view) return;
    const request = new AbortController();
    const cancel = () => {
      if (activeRequest !== cancel) return;
      request.abort();
      finish(replayMessages.cancelled, true);
    };
    activeRequest = cancel;
    view.pending.add(cancel);
    const timeout = setTimeout(cancel, 8000);
    content.replaceChildren();
    report("Replaying transaction…", false, true);

    function finish(message, canRetry) {
      clearTimeout(timeout);
      activeRequest = undefined;
      view.pending.delete(cancel);
      report(message, canRetry);
    }

    try {
      const path = "/replay/" + kind + "/" + key.block_hash + "/" + key.transaction_hash + "/" + key.index;
      const response = await fetch(path, {
        cache: "no-store", signal: request.signal, headers: { [instanceHeader]: view.instance },
      });
      if (activeRequest !== cancel || selectedView() !== view) return;
      if (!checkChainInstance(view, response)) return;
      const { status, data } = await readReplayJson(response);
      if (activeRequest !== cancel || selectedView() !== view) return;
      if (!Object.hasOwn(replayMessages, status)) throw new Error("Unknown replay status");
      if (status === "complete" || status === "truncated") {
        if (!response.ok || !data || !isReplayCount(data.omitted) ||
            data.key?.block_hash !== key.block_hash || data.key?.transaction_hash !== key.transaction_hash ||
            data.key?.index !== key.index) throw new Error("Invalid replay result");
        if (kind === "trace") renderReplayFrames(content, data);
        else renderReplayAccounts(content, data);
      }
      finish(replayMessages[status], ["busy", "cancelled", "unavailable", "failed"].includes(status));
    } catch (_) {
      if (activeRequest === cancel) finish("Replay failed. Could not read a valid replay response.", true);
    }
  }
}

function renderReplayFrames(parent, data) {
  const { frames, omitted } = data;
  if (!Array.isArray(frames) || frames.length > replayFrameLimit ||
      !frames.every((frame) => frame && isReplayCount(frame.depth) &&
        typeof frame.kind === "string" && /^[a-z0-9_]{1,24}$/.test(frame.kind) &&
        [frame.caller, frame.target, frame.context].every(isReplayAddress) &&
        isReplayQuantity(frame.value_wei) && isReplayQuantity(frame.gas_used) &&
        (frame.success === null || typeof frame.success === "boolean") &&
        isReplayCount(frame.revert_data_omitted) &&
        (frame.revert_data === null || (typeof frame.revert_data === "string" &&
          /^0x(?:[0-9a-f]{2}){0,256}$/.test(frame.revert_data))) &&
        (frame.reason == null || (typeof frame.reason === "string" && frame.revert_data_omitted === 0)))) {
    throw new Error("Invalid replay frames");
  }
  if (!frames.length) {
    parent.append(element("p", "No call frames recorded.", "muted"));
  } else {
    const list = element("ol", undefined, "object-list replay-frames");
    for (const [index, frame] of frames.entries()) {
      const row = element("li");
      row.dataset.indent = Math.min(frame.depth, 5);
      const result = frame.success === true ? "Success" : frame.success === false ? "Failed" : "Result unavailable";
      const details = detailDisclosure(row, frame.kind.toUpperCase() + " · Depth " + frame.depth + " · " + result);
      details.open = index === 0;
      appendFacts(details, fact("Caller", frame.caller, true), fact("Value (wei)", frame.value_wei),
        fact("Target", frame.target, true), fact("Gas used", frame.gas_used), fact("State context", frame.context, true));
      if (frame.revert_data !== null) {
        appendFacts(details, fact("Revert data", frame.revert_data, true));
        if (frame.reason) appendFacts(details, fact("Revert reason", frame.reason, true));
      }
      if (frame.revert_data_omitted > 0) {
        details.append(element("p", frame.revert_data_omitted + " revert data bytes omitted.", "muted"));
      }
      list.append(row);
    }
    parent.append(list);
  }
  if (omitted > 0) parent.append(element("p", omitted + " call frames omitted.", "muted"));
}

function isReplayAccountSide(side) {
  return side?.status === "absent" || (side?.status === "present" &&
    isReplayQuantity(side.balance_wei) && isReplayQuantity(side.nonce) &&
    (side.code_hash === null || isReplayHash(side.code_hash)));
}

function renderReplayAccounts(parent, data) {
  const { accounts, omitted } = data;
  let rows = Array.isArray(accounts) ? accounts.length : replayStateRowLimit + 1;
  if (rows > replayStateRowLimit || !accounts.every((account) => {
    if (!account || !isReplayAddress(account.address) || !isReplayAccountSide(account.before) ||
        !isReplayAccountSide(account.after) || !Array.isArray(account.storage)) return false;
    rows += account.storage.length;
    return rows <= replayStateRowLimit && account.storage.every((entry) =>
      entry && isReplayHash(entry.slot) && isReplayHash(entry.before) && isReplayHash(entry.after));
  })) throw new Error("Invalid replay accounts");

  appendObjects(parent, accounts, "No state changes recorded.", (account, index) => {
    const row = element("li");
    const details = detailDisclosure(row, account.address);
    details.classList.add("replay-account");
    details.open = index === 0;
    const sides = element("div", undefined, "replay-account-sides");
    for (const [caption, side] of [["Before transaction", account.before], ["After transaction", account.after]]) {
      const section = element("div");
      section.append(element("h4", caption));
      if (side.status === "absent") {
        section.append(element("p", "Account absent", "muted"));
      } else {
        appendFacts(section, fact("Balance (wei)", side.balance_wei, true),
          fact("Nonce", side.nonce), fact("Code hash", side.code_hash ?? "None", true));
      }
      sides.append(section);
    }
    details.append(sides);
    if (account.storage.length) {
      const slots = detailDisclosure(details, "Changed storage slots (" + account.storage.length + ")");
      slots.open = true;
      appendObjects(slots, account.storage, "", (entry) => {
        const slot = element("li");
        appendFacts(slot, fact("Slot", entry.slot, true), fact("Before transaction", entry.before, true),
          fact("After transaction", entry.after, true));
        return slot;
      });
    }
    return row;
  });
  if (omitted > 0) parent.append(element("p", omitted + " account or storage rows omitted.", "muted"));
}

function renderLog(log, period) {
  const item = element("li");
  const details = detailDisclosure(item, "Log index " + log.index);
  const emitter = period === null ? fact("Emitter", log.address, true) : nodeFact("Emitter",
    chainLink(log.address, { kind: "balance", period, address: log.address }), true);
  appendFacts(details, emitter, fact("Event data", log.data, true));
  appendObjects(details, [...(log.topics ?? []).entries()], "No topics.", ([index, topic]) =>
    objectRow("Topic " + index, [element("code", topic)]));
  if (log.omitted_data_bytes > 0) details.append(element("p", log.omitted_data_bytes + " event data bytes omitted.", "muted"));
  renderTransferInterpretation(details, log);
  return item;
}

const transferTopic = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
const abiWord = /^0x[\da-f]{64}$/i;
const indexedAddress = /^0x0{24}([\da-f]{40})$/i;

function renderTransferInterpretation(details, { topics, data, omitted_data_bytes: omitted }) {
  if (omitted !== 0 || topics?.[0]?.toLowerCase() !== transferTopic) return;
  const from = indexedAddress.exec(topics[1])?.[1];
  const to = indexedAddress.exec(topics[2])?.[1];
  if (!from || !to) return;
  const erc20 = topics.length === 3 && abiWord.test(data);
  const erc721 = topics.length === 4 && data === "0x" && abiWord.test(topics[3]);
  if (!erc20 && !erc721) return;

  const standard = erc20 ? "ERC-20" : "ERC-721";
  const word = erc20 ? data : topics[3];
  details.append(
    element("h4", standard + "-style Transfer interpretation"),
    element("p", "The signature and layout alone cannot identify the token standard.", "muted"),
  );
  appendFacts(details, fact("From", "0x" + from, true), fact("To", "0x" + to, true),
    fact(erc20 ? "Raw amount" : "Token ID", BigInt(word).toString(), true));
}

function balanceSide(side) {
  if (side?.status === "present") return exactTara(side.balance_wei);
  if (side?.status === "absent") return "0 TARA · Account absent";
  return "Historical state unavailable";
}

function renderBalanceRead(parent, data) {
  const previous = data.previous_period;
  appendFacts(parent,
    fact("Before · " + (previous == null ? "No predecessor at period 0" : "Period " + previous),
      previous == null ? "Unavailable" : balanceSide(data.before)),
    fact("After · Period " + data.period, balanceSide(data.after)),
    fact("Net change across this block", exactTara(data.net_change_wei, true)),
  );
  parent.append(element("p", "Transactions, fees and rewards can contribute to this block's balance change.", "muted"));
}

$("chain-back").addEventListener("click", leaveChainView);
$("chain-detail").addEventListener("cancel", (event) => {
  event.preventDefault();
  leaveChainView();
});
$("finalized-link").addEventListener("click", (event) => {
  event.preventDefault();
  const link = event.currentTarget;
  openChainView({ kind: "period", period: link.dataset.period }, link, "state", latest.instance);
});
$("block-chain-link").addEventListener("click", (event) => {
  event.preventDefault();
  openChainView({ kind: "dag", hash: selectedBlock.block.hash }, event.currentTarget, "block-title", selectedBlock.instance);
});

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
for (const filter of ["kind", "version", "priority", "peer", "packet-sort"]) {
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
