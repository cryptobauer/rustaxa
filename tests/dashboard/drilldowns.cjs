// Run with Node.js and Playwright with Chromium installed.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");
const { diagnosticJourney, narrowDiagnostics } = require("./drilldowns/diagnostics.cjs");
const { restartJourney, restartPaging, transferJourney, observeInspector } = require("./drilldowns/review.cjs");

const origin = "http://localhost:12345";
const assets = path.resolve(__dirname, "../../crates/rustaxa-public-api/src/dashboard_assets");
const timestamp = Date.UTC(2026, 0, 1, 12, 34, 56);
const hash = (value) => "0x" + value.toString(16).padStart(64, "0");
const address = (value) => "0x" + value.toString(16).padStart(40, "0");
const dagHash = hash(256);
const pbftHash = hash(257);
const competingHash = hash(258);
const transactionHash = hash(259);
const systemHash = hash(260);
const executionHash = hash(261);
const failedHash = hash(262);
const sender = address(1);
const created = address(2);
const emitter = address(3);
const settledDag = { hash: dagHash, author: sender, timestamp: "1767270896", level: "9007199254740993",
  pivot: hash(264), tips: [hash(265)], omitted_tips: 2, period: "42", position: "4" };
const transaction = { hash: transactionHash, period: "42", block_hash: executionHash, index: "1",
  system: false, from: sender, to: null, value_wei: "1000000000000000001", selector: null, success: true,
  gas_used: "12345", contract_address: created };
const period = { period: "42", hash: pbftHash, previous_hash: hash(267), proposer: address(4),
  timestamp: "1767270896", pivot: dagHash, order_hash: hash(268) };

function trace(id, kind, references, references_omitted = 0) {
  const gate = id === 1;
  return { id: String(id), packet_id: String(id), session: "7", kind, version: 6,
    peer: hash(269), priority: 1, outcome: gate ? "reader_deep_sync" : "domain_accepted", complete: true,
    references, references_omitted, stages: gate
      ? [{ from: "socket_reader", to: "reader_gate", decision: "reader_deep_sync", start_us: 0, end_us: 8, parent: null }]
      : [{ from: "socket_reader", to: "packet_queue", decision: "admitted", start_us: 0, end_us: 8, parent: null },
        { from: "dispatcher", to: "native_handler", decision: "domain_accepted", start_us: 10, end_us: 32, parent: null }] };
}

function snapshot(sequence, finalized) {
  const dag = Array.from({ length: 14 }, (_, level) => ({
    hash: level === 0 ? dagHash : hash(level), level, author: sender, origin: "remote",
  }));
  return { schema: 1, instance: "fixture", sequence, sampled_at_ms: timestamp + sequence * 1000,
    peer_count: 1, finalized_period: finalized, last_finalized_age_ms: 1000, peer_target_period: 42,
    gap: 42 - finalized, dag,
    activity: [{ id: 1, kind: "finalized", period: 42, hash: pbftHash, at_ms: timestamp }],
    packets: { traces: [
      trace(1, "TransactionPacket", []),
      trace(2, "DagBlockPacket", [{ kind: "dag", hash: dagHash }, { kind: "transaction", hash: transactionHash }], 2),
      trace(3, "VotePacket", [{ kind: "pbft", hash: competingHash, period: "42" }, { kind: "pbft", hash: pbftHash, period: "42" }]),
    ] } };
}

async function fixture(browser, viewport) {
  const page = await browser.newPage({ viewport });
  const failures = [];
  const requests = [];
  page.on("pageerror", (error) => failures.push(String(error)));
  await page.clock.install({ time: new Date(timestamp) });
  await page.clock.pauseAt(new Date(timestamp + 1000));
  await page.addInitScript(observeInspector);
  // Test that navigation rejects a late response even if the fetch does not observe its abort signal.
  await page.addInitScript(() => {
    const fetchOriginal = window.fetch;
    window.certificateResponses = 0;
    window.replayRequests = [];
    window.fetch = (url, options) => {
      if (url.startsWith("/replay/")) {
        const replay = { signal: options.signal, responded: false };
        window.replayRequests.push(replay);
        const settings = window.ignoreReplayAbort ? { ...options, signal: undefined } : options;
        return fetchOriginal(url, settings).then((response) => {
          replay.responded = true;
          return response;
        });
      }
      if (!url.startsWith("/detail/period/42/certificate")) return fetchOriginal(url, options);
      return fetchOriginal(url, { ...options, signal: undefined }).then((response) => {
        window.certificateResponses++;
        return response;
      });
    };
  });
  let latest = snapshot(1, 41);
  await page.route(origin + "/**", async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === "/snapshot.json") {
      await route.fulfill({ json: latest, headers: { "x-rustaxa-snapshot-age-ms": "0" } });
    } else if (url.pathname.startsWith("/detail/") || url.pathname.startsWith("/replay/")) {
      requests.push([url.pathname + url.search, route]);
    } else {
      await route.fulfill({ path: path.join(assets, url.pathname.slice(1) || "index.html") });
    }
  });
  await page.goto(origin);
  await page.locator("#freshness[data-state=live]").waitFor();

  async function takeRequest(url) {
    await page.waitForFunction(() => document.querySelector("#chain-detail").open);
    for (let attempt = 0; !requests.length && attempt < 100; attempt++) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    const request = requests.shift();
    assert.equal(request?.[0], url);
    assert.equal(request[1].request().headers()["x-rustaxa-instance"], latest.instance);
    return request[1];
  }

  function fulfill(request, data, status = "available", http = 200, instance = "fixture") {
    return request.fulfill({ status: http, json: { status, data },
      headers: { "x-rustaxa-instance": instance } });
  }

  const respond = async (url, data, status, http) => fulfill(await takeRequest(url), data, status, http);

  async function advanceOverview(finalized, instance = latest.instance) {
    const replacement = instance !== latest.instance;
    latest = { ...snapshot(replacement ? 1 : latest.sequence + 1, finalized), instance, chain_id: 17 };
    await page.evaluate(() => poll());
    await page.locator("#finalized-link").filter({ hasText: String(finalized) }).waitFor();
  }

  const chain = page.locator(".chain-view:visible");
  const getLink = (name) => chain.getByRole("link", { name, exact: true });
  const button = (name) => chain.getByRole("button", { name, exact: true });
  const back = () => page.locator("#chain-back").click();
  const shown = (text) => chain.getByText(text, { exact: true }).waitFor();
  const capture = async (name) => {
    if (process.env.DRILLDOWN_SCREENSHOTS) await page.screenshot({ path: path.join(process.env.DRILLDOWN_SCREENSHOTS, name + ".png") });
  };
  return { page, chain, requests, failures, takeRequest, respond, fulfill, advanceOverview, getLink, button, back, shown, capture };
}

const paged = (url, offset = 0) => url + "?offset=" + offset + "&limit=25";
const dagPath = "/detail/dag/" + dagHash;
const transactionPath = "/detail/transaction/" + transactionHash;
const periodPath = "/detail/period/42";

async function packetJourney(fixture) {
  const { page, chain, requests, respond, advanceOverview, getLink, button, back, shown, capture } = fixture;
  await page.getByRole("button", { name: /TransactionPacket .*packet 1/ }).click();
  assert.equal(await page.locator("#trace-references").isVisible(), false);
  assert.match(await page.locator("#waterfall").innerText(), /reader gate/);

  const graph = page.locator("#dag-scroll");
  await graph.evaluate((node) => { node.scrollLeft = 97; });
  const scroll = await graph.evaluate((node) => node.scrollLeft);
  assert(scroll > 0);
  await page.locator("#kind").selectOption("DagBlockPacket");
  await page.getByRole("button", { name: /DagBlockPacket .*packet 2/ }).click();
  await page.keyboard.press("ArrowDown");
  await page.getByText("2 additional references omitted.", { exact: true }).waitFor();
  const source = page.getByRole("link", { name: "DAG block " + dagHash });
  await source.focus();
  await page.keyboard.press("Enter");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "DAG block");
  const items = [{ hash: transactionHash, index: "0" }];
  await respond(paged(dagPath), { ...settledDag, period: null, position: null, items, next_offset: null });
  await shown("9007199254740993");
  await getLink(transactionHash).click();
  await respond(paged(transactionPath), null, "pending");
  await shown("This object is pending. Check again after the validator advances.");
  await advanceOverview(42);
  assert.equal(requests.length, 0);
  await button("Check again").click();
  await respond(paged(transactionPath), { ...transaction, next_offset: 25,
    items: [{ index: "0", address: emitter, topics: [hash(270)], data: "0x1234", omitted_data_bytes: 96 }] });
  await shown("1.000000000000000001 TARA");
  await shown("Contract creation");
  await shown("Success");
  await chain.getByText("Log index 0", { exact: true }).click();
  await shown("96 event data bytes omitted.");
  await shown(hash(270));
  await capture("packet-to-receipt");
  await getLink(emitter).click();
  await respond("/detail/balance/42/" + emitter, { address: emitter, period: "42", previous_period: "41",
    before: { status: "present", balance_wei: "9007199254740993000000000000000001" },
    after: { status: "present", balance_wei: "9007199254740993000000000000000000" }, net_change_wei: "-1" });
  await shown("-0.000000000000000001 TARA");
  await shown("9007199254740993.000000000000000001 TARA");
  await capture("receipt-to-balance");

  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), emitter);
  await chain.getByText("Compare native balance", { exact: true }).click();
  await getLink(sender).click();
  const senderBalance = { address: sender, period: "42", previous_period: "41",
    before: { status: "present", balance_wei: "1000000000000000001" } };
  await respond("/detail/balance/42/" + sender,
    { ...senderBalance, after: { status: "unavailable" }, net_change_wei: null }, "unavailable");
  await shown("1.000000000000000001 TARA");
  await shown("Historical state unavailable");
  await shown("Unavailable");
  await shown("The after-state for this period is unavailable.");
  await button("Check again").click();
  await respond("/detail/balance/42/" + sender,
    { ...senderBalance, after: { status: "present", balance_wei: "1000000000000000002" }, net_change_wei: "1" });
  await shown("+0.000000000000000001 TARA");
  await back();
  await getLink(created).click();
  await respond("/detail/balance/42/" + created, { address: created, period: "42", previous_period: "41",
    before: { status: "absent", balance_wei: "0" }, after: { status: "unavailable" }, net_change_wei: null }, "unavailable");
  await shown("0 TARA · Account absent");
  await shown("Historical state unavailable");
  await back();
  await button("Next page").click();
  await respond(paged(transactionPath, 25), null, "busy", 503);
  await shown("The validator is busy with other detail requests.");
  await button("Check again").click();
  await respond(paged(transactionPath, 25), { ...transaction, next_offset: null,
    items: [{ index: "25", address: emitter, topics: [], data: "0x", omitted_data_bytes: 0 }] });
  await shown("Log index 25");
  await back();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), transactionHash);
  await button("Check again").click();
  await respond(paged(dagPath), { ...settledDag, items, next_offset: null });
  await shown("4");
  await getLink("Period 42").click();
  await respond(periodPath, period);
  await shown("PBFT block identifiers");
  await back();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Period 42");
  await back();
  assert.equal(await source.evaluate((node) => node === document.activeElement), true);
  assert.equal(await page.locator("#kind").inputValue(), "DagBlockPacket");
  assert.equal(await graph.evaluate((node) => node.scrollLeft), scroll);
  assert.equal(await page.locator("#waterfall .stage").nth(1).getAttribute("aria-pressed"), "true");
  console.log("PASS reader gate, packet links, exact receipt and balance, retry, paging, and overview state");
}

async function periodJourney(fixture) {
  const { page, chain, takeRequest, fulfill, respond, getLink, button, back, shown, capture } = fixture;
  await page.locator("#finalized-link").click();
  await respond(periodPath, period);
  await chain.getByText("PBFT block identifiers", { exact: true }).click();
  await shown(pbftHash);
  await chain.getByText("Certificate", { exact: true }).click();
  await respond(paged(periodPath + "/certificate"), null, "unavailable");
  await shown("Certificate details unavailable.");
  await button("Check again").click();
  const stale = await takeRequest(paged(periodPath + "/certificate"));
  await chain.getByText("Finalized DAG order", { exact: true }).click();
  await respond(paged(periodPath + "/dag"), { period: "42", hash: pbftHash, items: [{ hash: dagHash, index: "4" }], next_offset: null });
  await getLink(dagHash).click();
  await respond(paged(dagPath), { ...settledDag, items: [], next_offset: null });
  const certificate = { period: "42", hash: pbftHash, round: "999", step: "3", vote_count: "2",
    items: [{ voter: sender, index: "0" }, { voter: null, index: "1" }], next_offset: null };
  await fulfill(stale, certificate);
  await shown("This block has no transactions.");
  assert.equal(await chain.getByText("999", { exact: true }).count(), 0);
  await back();
  await shown("Request interrupted. Check again to continue.");
  await button("Check again").click();
  await respond(paged(periodPath + "/certificate"), { ...certificate, round: "5" });
  await shown("Voter unavailable");
  await shown("5");
  await chain.getByText("Recorded voters", { exact: true }).scrollIntoViewIfNeeded();
  await capture("period-certificate");
  await chain.getByText("Finalized execution", { exact: true }).click();
  await respond(paged(periodPath + "/execution"), { period: "42", number: "42", hash: executionHash, gas_used: "80000",
    items: [{ hash: systemHash, index: "0", system: true }, { hash: transactionHash, index: "1", system: false },
      { hash: failedHash, index: "2", system: false }], next_offset: null });
  await shown("Execution index 0 · System transaction");
  await shown(executionHash);
  await capture("period-dag-execution-certificate");
  await getLink(failedHash).click();
  await respond(paged("/detail/transaction/" + failedHash), { ...transaction, hash: failedHash, index: "2",
    to: emitter, selector: "0x12345678", success: false, contract_address: null, items: [], next_offset: null });
  await shown("Failed");
  await shown("1.000000000000000001 TARA");
  await shown("No receipt logs.");
  await back();
  await page.clock.runFor(3000);
  await page.locator("#freshness[data-state=stale]").waitFor();
  await shown("Execution index 0 · System transaction");
  await back();

  await page.locator("#kind").selectOption("VotePacket");
  await page.getByRole("button", { name: /VotePacket .*packet 3/ }).click();
  await page.getByRole("link", { name: "Observed PBFT block · Period 42 " + competingHash }).click();
  await respond(periodPath + "?target=" + competingHash,
    { period: "42", observed_hash: competingHash, canonical_hash: pbftHash }, "mismatch");
  await chain.getByRole("heading", { name: "Observed PBFT block · Period 42" }).waitFor();
  await shown("The observed PBFT hash differs from the canonical PBFT hash for this period.");
  assert.equal(await chain.getByText("Finalized execution", { exact: true }).count(), 0);
  await back();
  await page.getByRole("link", { name: "Observed PBFT block · Period 42 " + pbftHash }).click();
  await respond(periodPath + "?target=" + pbftHash, period);
  await shown("Finalized execution");
  console.log("PASS period sections, certificate recheck, stale response rejection, freshness, and PBFT target identity");
}

async function narrowJourney(fixture) {
  const { page, chain, respond, shown, capture, advanceOverview } = fixture;
  await page.getByRole("link", { name: "Finalized a period" }).focus();
  await page.keyboard.press("Enter");
  await respond(periodPath, period);
  await shown("Certificate");
  await advanceOverview(42);
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Finalized a period");
  await page.locator("#finalized-link").focus();
  await page.keyboard.press("Enter");
  await respond(periodPath, period);
  await chain.getByText("Finalized execution", { exact: true }).click();
  await respond(paged(periodPath + "/execution"), { period: "42", number: "42", hash: executionHash, gas_used: "0",
    items: [], next_offset: null });
  await shown("No transactions executed in this period.");
  const fits = await chain.evaluate((node) => node.scrollWidth <= node.clientWidth);
  assert(fits);
  await capture("narrow-period");
  console.log("PASS narrow keyboard navigation, replaced activity-link focus, and empty execution");
}

async function run() {
  const browser = await chromium.launch({ args: ["--no-sandbox"] });
  try {
    const desktop = await fixture(browser, { width: 1130, height: 900 });
    await packetJourney(desktop);
    await periodJourney(desktop);
    assert.deepEqual(desktop.failures, []);
    const narrow = await fixture(browser, { width: 360, height: 780 });
    await narrowJourney(narrow);
    assert.deepEqual(narrow.failures, []);
    const fixtures = { period, executionHash, pbftHash, transaction, transactionPath, emitter, hash };
    for (const order of ["overview-first", "detail-first", "nested"]) {
      const current = await fixture(browser, { width: 1130, height: 900 });
      await current.advanceOverview(42);
      await restartJourney(current, fixtures, order);
      assert.deepEqual(current.failures, []);
      await current.page.close();
    }
    for (const action of ["Next page", "Check again"]) {
      const current = await fixture(browser, { width: 1130, height: 900 });
      await current.advanceOverview(42);
      await restartPaging(current, fixtures, action);
      assert.deepEqual(current.failures, []);
      await current.page.close();
    }
    const receipt = await fixture(browser, { width: 1130, height: 900 });
    await transferJourney(receipt, fixtures);
    assert.deepEqual(receipt.failures, []);
    const diagnostics = await fixture(browser, { width: 1130, height: 900 });
    await diagnosticJourney(diagnostics, fixtures);
    assert.deepEqual(diagnostics.failures, []);
    const narrowReplay = await fixture(browser, { width: 360, height: 780 });
    await narrowDiagnostics(narrowReplay, fixtures);
    assert.deepEqual(narrowReplay.failures, []);
  } finally {
    await browser.close();
  }
}

run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
