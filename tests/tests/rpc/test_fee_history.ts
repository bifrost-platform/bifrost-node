import { expect } from 'chai';

import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';

const range = (n: number) => [...Array(n).keys()];

async function feeHistory(context: INodeContext, percentiles: number[]): Promise<any> {
  return customWeb3Request(context.web3, 'eth_feeHistory', ['0x3', 'latest', percentiles]);
}

async function feeHistoryError(context: INodeContext, percentiles: number[]): Promise<string> {
  return feeHistory(context, percentiles).then(
    () => 'no error',
    (e) => String(e?.message ?? e),
  );
}

describeDevNode('eth_feeHistory', (context) => {
  before('produce blocks and wait for the fee history cache', async function () {
    for (let i = 0; i < 3; i++) {
      await context.createBlock();
    }
    // The cache is filled from block import notifications, after `createBlock` returns.
    const latest = Number(await context.web3.eth.getBlockNumber());
    for (let i = 0; i < 50; i++) {
      const res = await feeHistory(context, []);
      if (Number(res.oldestBlock) + res.gasUsedRatio.length - 1 === latest) {
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    throw new Error('fee history cache did not reach the latest block');
  });

  it('returns a reward per percentile per block', async function () {
    const res = await feeHistory(context, [25, 75]);
    expect(res.reward).to.have.lengthOf(res.gasUsedRatio.length);
    for (const rewards of res.reward) {
      expect(rewards).to.have.lengthOf(2);
    }
  });

  it('accepts up to 100 percentiles', async function () {
    const res = await feeHistory(context, range(100));
    expect(res.reward[0]).to.have.lengthOf(100);
  });

  it('rejects more than 100 percentiles', async function () {
    expect(await feeHistoryError(context, range(101))).to.match(/over the query limit 100/);
  });

  it('rejects percentiles out of range or not strictly ascending', async function () {
    expect(await feeHistoryError(context, [50, 101])).to.match(/invalid reward percentile: 101/);
    expect(await feeHistoryError(context, [-1])).to.match(/invalid reward percentile: -1/);
    expect(await feeHistoryError(context, [50, 25])).to.match(/strictly ascending/);
    expect(await feeHistoryError(context, [50, 50])).to.match(/strictly ascending/);
  });
});
