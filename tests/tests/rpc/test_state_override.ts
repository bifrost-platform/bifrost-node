import { expect } from 'chai';

import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';

async function rpc(context: INodeContext, method: string, params: any[]): Promise<{ result?: any, error?: string }> {
  return customWeb3Request(context.web3, method, params).then(
    (result) => ({ result }),
    (e) => ({ error: String(e?.message ?? e) }),
  );
}

// Reverts unless storage slot 0 is set: `if (sload(0) == 0) revert(0, 0)`.
const GUARDED = '0x600054600a57600080fd5b00';
// Deploys GUARDED.
const DEPLOY_GUARDED = '0x600c600c600039600c6000f3' + GUARDED.slice(2);
const TARGET = '0x5000000000000000000000000000000000000005';
// An account the chain has never held.
const NEW = '0x6000000000000000000000000000000000000006';
const SLOT_0 = '0x' + '00'.repeat(32);
const ONE = '0x' + '00'.repeat(31) + '01';
const hex = (value: bigint) => '0x' + value.toString(16);

describeDevNode('eth_call and eth_estimateGas - state overrides', (context) => {
  const estimate = (request: object, overrides?: object) =>
    rpc(context, 'eth_estimateGas', overrides ? [request, 'latest', overrides] : [request, 'latest']);
  const call = (request: object, overrides?: object) =>
    rpc(context, 'eth_call', overrides ? [request, 'latest', overrides] : [request, 'latest']);
  const guarded = { [TARGET]: { code: GUARDED, state: { [SLOT_0]: ONE } } };
  let gasPrice: string;
  let gas: string;

  before(async function () {
    gasPrice = await customWeb3Request(context.web3, 'eth_gasPrice', []);
  });

  it('eth_estimateGas runs the code and storage the overrides set, as eth_call does', async function () {
    const code = { [TARGET]: { code: GUARDED } };
    const withDiff = { [TARGET]: { code: GUARDED, stateDiff: { [SLOT_0]: ONE } } };

    // A transfer to an account without code costs 21,000; with overridden code, it runs it.
    expect(await estimate({ to: TARGET })).to.deep.equal({ result: '0x5208' });
    const reverted = await call({ to: TARGET }, code);
    expect(reverted.error).to.exist;
    expect(await estimate({ to: TARGET }, code)).to.deep.equal(reverted);

    // `stateDiff` goes through the node's overlay, `state` through the runtime call.
    gas = (await estimate({ to: TARGET }, withDiff)).result;
    expect(BigInt(gas)).to.be.greaterThan(21_000n);
    expect(await estimate({ to: TARGET }, guarded)).to.deep.equal({ result: gas });
    expect(await call({ to: TARGET }, guarded)).to.deep.equal({ result: '0x' });

    const both = { [TARGET]: { code: GUARDED, state: { [SLOT_0]: ONE }, stateDiff: { [SLOT_0]: ONE } } };
    expect((await estimate({ to: TARGET }, both)).error).to.match(/mutually exclusive/);
  });

  it('a balance override funds an account the chain has never held', async function () {
    const rich = { [NEW]: { balance: hex(10n ** 21n) } };
    const paid = { from: NEW, to: TARGET, value: '0x1', gasPrice };
    expect((await estimate(paid, guarded)).error).to.match(/insufficient funds/);
    expect(await estimate(paid, { ...guarded, ...rich })).to.deep.equal({ result: gas });
    expect(await call(paid, { ...guarded, ...rich })).to.deep.equal({ result: '0x' });

    // Contract creations take the overrides too, in eth_estimateGas and eth_call.
    const creation = { from: NEW, data: DEPLOY_GUARDED, value: '0x1', gasPrice };
    expect((await estimate(creation)).error).to.match(/insufficient funds/);
    expect(BigInt((await estimate(creation, rich)).result)).to.be.greaterThan(53_000n);
    expect((await call(creation)).error).to.exist;
    expect(await call(creation, rich)).to.deep.equal({ result: GUARDED });
  });

  it('refuses an oversized code override, in eth_call and eth_estimateGas', async function () {
    const code = (length: number) => ({ [TARGET]: { code: '0x' + '00'.repeat(length) } });
    expect(await call({ to: TARGET }, code(49_152))).to.deep.equal({ result: '0x' });
    for (const run of [call, estimate]) {
      expect((await run({ to: TARGET }, code(49_153))).error).to.match(/the limit is 49152/);
    }
  });

  it('reads the fee fields as Geth does', async function () {
    // gasPrice with an EIP-1559 field is refused.
    for (const fee of [{ maxFeePerGas: gasPrice }, { maxPriorityFeePerGas: '0x0' }]) {
      const request = { to: TARGET, gasPrice, ...fee };
      expect((await estimate(request)).error).to.match(/both gasPrice and/);
      expect((await call(request)).error).to.match(/both gasPrice and/);
    }

    // maxFeePerGas alone caps the gas by the sender's funds, as gasPrice does.
    // Funds for 22,000 gas: less than the call needs.
    const short = { ...guarded, [NEW]: { balance: hex(22_000n * BigInt(gasPrice)) } };
    expect((await estimate({ from: NEW, to: TARGET, gasPrice }, short)).error).to.match(/exceeds allowance/);
    expect((await estimate({ from: NEW, to: TARGET, maxFeePerGas: gasPrice }, short)).error).to.match(/exceeds allowance/);
    const enough = { ...guarded, [NEW]: { balance: hex(10n ** 21n) } };
    expect(await estimate({ from: NEW, to: TARGET, maxFeePerGas: gasPrice }, enough)).to.deep.equal({ result: gas });

    // Without a gas limit, eth_call caps it by the sender's funds: a fee cap needs no fortune.
    const modest = { ...guarded, [NEW]: { balance: hex(10n ** 18n) } };
    expect(await call({ from: NEW, to: TARGET, maxFeePerGas: gasPrice }, modest)).to.deep.equal({ result: '0x' });
  });
});
