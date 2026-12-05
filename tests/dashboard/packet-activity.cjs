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

function row(kind, version, received = 0, receivedDelta = 0, outbound = 0, outboundDelta = 0) {
  return { kind, version, priority: 1, received, received_delta: receivedDelta, admitted: received,
    outbound, outbound_delta: outboundDelta };
}

function snapshot(sequence, peerCount, rows) {
  return { schema: 1, instance: "packet-fixture", sequence, sampled_at_ms: start + sequence * 1000,
    peer_count: peerCount, packets: { interval_ms: 1000, queue_depth: [0, 0, 0], rows } };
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
    let latest = snapshot(1, 0, unused);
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
    assert.deepEqual(await kinds(), ["", dag, pillar, status, vote]);

    // Recent traffic outranks a larger lifetime total. The kind filter sums across versions.
    await publish(snapshot(2, 1, [row(dag, 6, 100, 0), row(pillar, 6), row(status, 5, 0, 0, 2, 2),
      row(status, 6, 2, 2), row(vote, 6, 3, 3)]));
    assert.equal(await page.locator("#counter-status").isVisible(), false);
    assert.deepEqual(await kinds(), ["", status, vote, dag, pillar]);
    assert.deepEqual((await rows()).map((cells) => cells.slice(0, 2)),
      [[vote, "v6"], [status, "v5"], [status, "v6"], [dag, "v6"], [pillar, "v6"]]);
    assert.deepEqual((await rows())[1].slice(3, 7), ["0", "0", "0", "2"]);

    // A rare kind remains selectable. Updates do not reorder the focused native picker.
    await kind.focus();
    await kind.selectOption(pillar);
    await publish(snapshot(3, 1, [row(dag, 6, 100), row(pillar, 6, 1, 1), row(status, 5, 0, 0, 2),
      row(status, 6, 2), row(vote, 6, 3)]));
    assert.deepEqual(await kinds(), ["", status, vote, dag, pillar]);
    assert.equal(await kind.inputValue(), pillar);
    assert.deepEqual((await rows())[0].slice(3, 7), ["1", "1", "1", "0"]);
    await page.locator("#version").focus();
    await publish(snapshot(4, 1, latest.packets.rows));
    assert.deepEqual(await kinds(), ["", pillar, dag, status, vote]);
    assert.equal(await kind.inputValue(), pillar);
    assert.deepEqual(errors, []);
    console.log("PASS zeros with no peers, bidirectional activity order, exact totals, and rare-kind selection across polling");
  } finally {
    await browser.close();
  }
}

run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
