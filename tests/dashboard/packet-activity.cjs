// Run with Node.js and Playwright with Chromium installed.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

const origin = "http://localhost:12345";
const assets = path.resolve(__dirname, "../../crates/rustaxa-public-api/src/dashboard_assets");
const start = Date.UTC(2026, 0, 1);
const dag = "DagBlockPacket";
const pillar = "PillarVotePacket";
const status = "StatusPacket";
const vote = "VotePacket";
const priorities = { [vote]: 0, [dag]: 1, [pillar]: 2, [status]: 2 };

function row(kind, version, received = 0, receivedDelta = 0, outbound = 0, outboundDelta = 0) {
  return { kind, version, priority: priorities[kind], received, received_delta: receivedDelta, admitted: received,
    outbound, outbound_delta: outboundDelta };
}

function snapshot(sequence, peerCount, rows, interval = 1000) {
  return { schema: 1, instance: "packet-fixture", sequence, sampled_at_ms: start + sequence * 1000,
    peer_count: peerCount, packets: { interval_ms: interval, queue_depth: [0, 0, 0], rows } };
}

async function run() {
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({ locale: "en-US" });
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.clock.install({ time: new Date(start) });
    await page.clock.pauseAt(new Date(start + 1000));
    const unused = [row(dag, 6), row(pillar, 6), row(status, 5), row(status, 6), row(vote, 6)];
    let latest = snapshot(1, 0, unused, 0);
    await page.route(origin + "/**", async (route) => {
      const url = new URL(route.request().url());
      if (url.pathname === "/snapshot.json") {
        await route.fulfill({ json: latest, headers: { "x-rustaxa-snapshot-age-ms": "0" } });
      } else {
        await route.fulfill({ path: path.join(assets, url.pathname.slice(1) || "index.html") });
      }
    });
    await page.goto(origin);
    await page.locator("#counter-status").waitFor();
    assert.match(await page.locator("#counter-status").innerText(), /No peers connected/);
    const kind = page.locator("#kind");
    const kinds = () => kind.locator("option").evaluateAll((options) => options.map((option) => option.value));
    const rows = () => page.locator("#packet-rows tr").evaluateAll((rows) =>
      rows.map((row) => Array.from(row.cells, (cell) => cell.textContent)));
    const publish = async (update) => {
      latest = update;
      await page.evaluate(() => poll());
      await page.waitForFunction((sequence) => visible?.sequence === sequence, update.sequence);
    };
    const rate = () => page.locator("#packet-rate").innerText();
    const queueRates = () => page.locator(".queue-rate span").allTextContents();
    const sort = page.locator("#packet-sort");
    const sortDirection = () => page.locator("#received-heading").getAttribute("aria-sort");
    const packetOrder = async () => (await rows()).map((cells) => cells.slice(0, 2));
    assert.deepEqual(await kinds(), ["", dag, pillar, status, vote]);
    assert.equal(await rate(), "Unknown");
    assert.deepEqual(await queueRates(), ["Unknown", "Unknown", "Unknown"]);
    assert.equal(await sort.inputValue(), "descending");
    assert.equal(await sortDirection(), "descending");
    await publish(snapshot(2, 0, unused));
    assert.equal(await rate(), "0");
    assert.deepEqual(await queueRates(), ["0", "0", "0"]);

    // Sort by cumulative receipts. The picker combines all capability versions.
    const active = [row(dag, 6, 100), row(pillar, 6), row(status, 5, 2, 2, 9, 9),
      row(status, 6, 2, 2), row(vote, 6, 3, 3)];
    await publish(snapshot(3, 1, active, 800));
    assert.equal(await rate(), "8.75");
    assert.deepEqual(await queueRates(), ["3.75", "0", "5"]);
    assert.equal(await page.locator("#counter-status").isVisible(), false);
    assert.deepEqual(await kinds(), ["", dag, status, vote, pillar]);
    assert.deepEqual(await packetOrder(), [[dag, "v6"], [vote, "v6"], [status, "v5"], [status, "v6"], [pillar, "v6"]]);
    assert.deepEqual((await rows())[2].slice(3, 7), ["2.5", "2", "2", "9"]);

    await sort.focus();
    await sort.selectOption("ascending");
    assert.equal(await sortDirection(), "ascending");
    assert.deepEqual(await kinds(), ["", pillar, vote, status, dag]);
    assert.deepEqual(await packetOrder(), [[pillar, "v6"], [status, "v5"], [status, "v6"], [vote, "v6"], [dag, "v6"]]);

    // Filtering and a subsequent poll preserve the user's choice and the overall rate.
    await kind.focus();
    await kind.selectOption(pillar);
    assert.equal(await rate(), "8.75");
    assert.deepEqual(await queueRates(), ["3.75", "0", "5"]);
    const reordered = [row(dag, 6, 102, 2), row(pillar, 6, 6, 6), row(status, 5, 2, 0, 9),
      row(status, 6, 2), row(vote, 6, 3)];
    await publish(snapshot(4, 1, reordered));
    assert.equal(await rate(), "8");
    assert.deepEqual(await queueRates(), ["0", "2", "6"]);
    assert.equal(await sortDirection(), "ascending");
    assert.deepEqual(await kinds(), ["", pillar, vote, status, dag]);
    assert.equal(await kind.inputValue(), pillar);
    assert.deepEqual((await rows())[0].slice(3, 7), ["6", "6", "6", "0"]);

    await sort.focus();
    await sort.selectOption("descending");
    assert.equal(await kind.inputValue(), pillar);
    await kind.selectOption("");
    assert.deepEqual(await kinds(), ["", dag, pillar, status, vote]);
    assert.deepEqual(await packetOrder(), [[dag, "v6"], [pillar, "v6"], [vote, "v6"], [status, "v5"], [status, "v6"]]);
    assert.equal(await sortDirection(), "descending");
    const incomplete = reordered.map((row) => row.kind === status && row.version === 5
      ? { ...row, received_delta: null } : row);
    await publish(snapshot(5, 1, incomplete));
    assert.equal(await rate(), "Unknown");
    assert.deepEqual(await queueRates(), ["0", "2", "Unknown"]);
    assert.deepEqual(errors, []);
    console.log("PASS overall and priority packet rates, sorting in both directions, and selection across polling");
  } finally {
    await browser.close();
  }
}

run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
