import { expect } from 'chai';
import { ethers } from 'ethers';

import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { createTransaction } from '../transactions';
import { sleep } from '../utils';

// Emits as many empty LOG0s as the first calldata word says; the init code returns it.
const EMITTER_RUNTIME = '5f355b80156012575f5fa060019003600256' + '5b00';
const EMITTER_INIT = '0x6014806009' + '5f395ff3' + EMITTER_RUNTIME;

async function deployEmitter(context: INodeContext): Promise<string> {
  const raw = await createTransaction(context, { data: EMITTER_INIT, gas: 200_000 });
  const { txResults } = await context.createBlock({ transactions: [raw] });
  const receipt = await context.web3.eth.getTransactionReceipt(txResults[0] as string);
  expect(receipt.status).to.equal(1n, 'emitter deploy status');
  return receipt.contractAddress!;
}

// Seals one block in which `emitter` emits `count` logs.
async function emitLogs(context: INodeContext, emitter: string, count: number) {
  const raw = await createTransaction(context, {
    to: emitter,
    data: ethers.toBeHex(count, 32),
    gas: 30_000 + count * 450,
  });
  const { txResults } = await context.createBlock({ transactions: [raw] });
  expect(txResults[0]).to.match(/^0x/, 'emit tx accepted by the pool');
}

// `eth_subscribe('logs', filter)` on its own websocket; counts the notifications it receives.
async function subscribeLogs(context: INodeContext, filter: object) {
  const ws = new WebSocket(`ws://127.0.0.1:${context.rpcPort}`);
  const sub = { received: 0, close: () => ws.close() };
  await new Promise<void>((resolve, reject) => {
    ws.onerror = reject;
    ws.onopen = () => ws.send(JSON.stringify({
      jsonrpc: '2.0', id: 1, method: 'eth_subscribe', params: ['logs', filter],
    }));
    ws.onmessage = (msg) => {
      const data = JSON.parse(msg.data as string);
      if (data.id === 1) resolve();
      else if (data.method === 'eth_subscription') sub.received++;
    };
  });
  return sub;
}

async function waitForCount(sub: { received: number }, count: number, timeoutMs = 10_000) {
  const end = Date.now() + timeoutMs;
  while (sub.received < count && Date.now() < end) await sleep(100);
}

describeDevNode('Logs journal - eth_subscribe and filters', (context) => {
  let x: string;
  let y: string;

  before('deploy two log emitters', async function () {
    x = await deployEmitter(context);
    y = await deployEmitter(context);
  });

  it('delivers every matching log of a block, beyond the subscription send buffer', async function () {
    // The send buffer used to close a subscription after ~80 matching logs in one block.
    const sub = await subscribeLogs(context, { address: y });
    await emitLogs(context, y, 500);
    await waitForCount(sub, 500);
    sub.close();
    expect(sub.received).to.equal(500);
  });

  it('keeps other subscriptions and filters alive across a block over the old per-block cap', async function () {
    // Upstream caps a journal entry at 10k logs / 4 MiB; a larger block closed every logs
    // subscription and failed every log filter, including ones that never matched it.
    // 20k logs are over both: each is a `Log` of 260+ bytes even with no topics or data.
    this.timeout(90_000);
    const subX = await subscribeLogs(context, { address: x });
    const subY = await subscribeLogs(context, { address: y });
    const filterX = await customWeb3Request(context.web3, 'eth_newFilter', [{ address: x }]);

    await emitLogs(context, x, 1);
    await emitLogs(context, y, 20_000);
    await emitLogs(context, x, 1);
    await waitForCount(subY, 20_000, 30_000);
    await waitForCount(subX, 2);
    subX.close();
    subY.close();

    expect(subX.received).to.equal(2);
    expect(subY.received).to.equal(20_000);
    const changes = await customWeb3Request(context.web3, 'eth_getFilterChanges', [filterX]);
    expect(changes).to.have.lengthOf(2);
  });
});

describeDevNode('Logs journal - --logs-journal-max-total-bytes', (context) => {
  it('fails log filters after a block whose logs exceed the configured budget', async function () {
    const x = await deployEmitter(context);
    const y = await deployEmitter(context);
    const filterX = await customWeb3Request(context.web3, 'eth_newFilter', [{ address: x }]);

    await emitLogs(context, x, 1);
    expect(await customWeb3Request(context.web3, 'eth_getFilterChanges', [filterX])).to.have.lengthOf(1);

    // 1000 logs are 260+ KB, over the 100 KB budget set below.
    await emitLogs(context, y, 1000);
    await emitLogs(context, x, 1);
    const err = await customWeb3Request(context.web3, 'eth_getFilterChanges', [filterX]).then(() => null, (e) => e);
    expect(String(err?.message ?? err)).to.match(/incomplete reorg journal entry/);
  });
}, false, 'Legacy', ['--logs-journal-max-total-bytes=100000']);

describeDevNode('Logs journal - --max-past-logs', (context) => {
  it('drops a log filter that matched more logs than allowed since its last poll', async function () {
    const x = await deployEmitter(context);
    const filter = await customWeb3Request(context.web3, 'eth_newFilter', [{ address: x }]);
    const poll = (id: unknown) =>
      customWeb3Request(context.web3, 'eth_getFilterChanges', [id]).then(() => null, (e) => e);

    await emitLogs(context, x, 6); // over the limit of 5 set below
    expect(String((await poll(filter))?.message)).to.match(/more than 5 results; recreate the filter/);
    expect(String((await poll(filter))?.message)).to.match(/does not exist/);

    const recreated = await customWeb3Request(context.web3, 'eth_newFilter', [{ address: x }]);
    await emitLogs(context, x, 5);
    expect(await customWeb3Request(context.web3, 'eth_getFilterChanges', [recreated])).to.have.lengthOf(5);
  });
}, false, 'Legacy', ['--max-past-logs=5']);
