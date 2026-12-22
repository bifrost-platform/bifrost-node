import { expect } from 'chai';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { createTransaction } from '../transactions';
import { sleep } from '../utils';

export async function getEmptyRawTx(context: INodeContext) {
  return createTransaction(context, {
    privateKey: '0x5fb92d6e98884f76de468fa3f6278f8807c48bebc13595d45af5bdc4da702133',
    to: '0x3Cd0A705a2DC65e5b1E1205896BaA2be8A07c6e0',
    gas: 21000
  });
}

describeDevNode('TxPool - Genesis', (context) => {
  it('should be empty', async function () {
    const inspect = await customWeb3Request(context.web3, 'txpool_inspect', []);
    expect(inspect.pending).to.be.empty;
    const content = await customWeb3Request(context.web3, 'txpool_content', []);
    expect(content.pending).to.be.empty;
    const status = await customWeb3Request(context.web3, 'txpool_status', []);
    expect(status).to.deep.equal({ pending: '0x0', queued: '0x0' });
  });
});

describeDevNode('Txpool - Pending Ethereum transaction', (context) => {
  let txHash: string;
  before('Setup: Create transaction', async () => {
    const rawTx = await getEmptyRawTx(context);
    txHash = (await customWeb3Request(context.web3, 'eth_sendRawTransaction', [rawTx]));
  });

  it('should appear in txpool inspection', async function () {
    const inspect = await customWeb3Request(context.web3, 'txpool_inspect', []);
    const data = inspect.pending['0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac'][context.web3.utils.toHex(0)];
    expect(data).to.equal('0x3cd0a705a2dc65e5b1e1205896baa2be8a07c6e0: 0 wei + 21000 gas x 1000000000000 wei');
  });

  it('should be counted in txpool status', async function () {
    const status = await customWeb3Request(context.web3, 'txpool_status', []);
    expect(status).to.deep.equal({ pending: '0x1', queued: '0x0' });
  });

  it('should be marked as pending', async function () {
    const pendingTransaction = (
      await customWeb3Request(context.web3, 'eth_getTransactionByHash', [txHash])
    );
    expect(pendingTransaction).to.include({
      blockNumber: null,
      hash: txHash
    });
  });

  it('should appear in txpool content', async function () {
    const content = await customWeb3Request(context.web3, 'txpool_content', []);
    const data = content.pending['0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac'][context.web3.utils.toHex(0)];
    expect(data).to.include({
      blockHash: null,
      blockNumber: null,
      from: '0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac',
      hash: txHash,
      nonce: context.web3.utils.toHex(0),
      to: '0x3cd0a705a2dc65e5b1e1205896baa2be8a07c6e0',
      value: '0x0',
    });
  });
});

describeDevNode('Txpool - New block', (context) => {
  before('Setup: Create transaction and empty block', async () => {
    const rawTx = await getEmptyRawTx(context);
    await context.createBlock({ transactions: [rawTx] });
    await context.createBlock();
  });

  it('should reset the txpool', async function () {
    const inspect = await customWeb3Request(context.web3, 'txpool_inspect', []);
    expect(inspect.pending).to.be.empty;
    let content = await customWeb3Request(context.web3, 'txpool_content', []);
    expect(content.pending).to.be.empty;
  });
});

describeDevNode('Txpool - Queued Ethereum transaction', (context) => {
  // Each describe runs on a fresh dev chain, so this sender starts at nonce 0.
  const sender = TEST_CONTROLLERS[2];
  const from = sender.public.toLowerCase();
  const transfer = (nonce: number) => createTransaction(context, {
    from: sender.public,
    privateKey: sender.private,
    to: TEST_CONTROLLERS[0].public,
    value: 5,
    gas: 21000,
    nonce,
  });
  const hashes: string[] = [];

  it('should hold a transaction after a nonce gap as queued', async function () {
    hashes[1] = await customWeb3Request(context.web3, 'eth_sendRawTransaction', [await transfer(1)]);

    expect(await customWeb3Request(context.web3, 'txpool_status', [])).to.deep.equal({ pending: '0x0', queued: '0x1' });
    const content = await customWeb3Request(context.web3, 'txpool_content', []);
    expect(content.pending).to.be.empty;
    expect(content.queued[from]['0x1']).to.include({ hash: hashes[1], nonce: '0x1', value: '0x5', blockNumber: null });
    const inspect = await customWeb3Request(context.web3, 'txpool_inspect', []);
    expect(inspect.queued[from]['0x1']).to.equal('0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac: 5 wei + 21000 gas x 1000000000000 wei');
  });

  it('should move it to pending once the gap is filled', async function () {
    hashes[0] = await customWeb3Request(context.web3, 'eth_sendRawTransaction', [await transfer(0)]);

    expect(await customWeb3Request(context.web3, 'txpool_status', [])).to.deep.equal({ pending: '0x2', queued: '0x0' });
    const content = await customWeb3Request(context.web3, 'txpool_content', []);
    expect(content.queued).to.be.empty;
    expect(content.pending[from]['0x0'].hash).to.equal(hashes[0]);
    expect(content.pending[from]['0x1'].hash).to.equal(hashes[1]);
  });

  it('should include both in the next block', async function () {
    await context.createBlock();
    for (const hash of hashes) {
      expect((await context.web3.eth.getTransactionReceipt(hash)).status).to.equal(1n);
    }
    // The pool drops included transactions after the block is imported, which createBlock does not wait for.
    let status;
    for (let i = 0; i < 50; i++) {
      status = await customWeb3Request(context.web3, 'txpool_status', []);
      if (status.pending === '0x0') break;
      await sleep(100);
    }
    expect(status).to.deep.equal({ pending: '0x0', queued: '0x0' });
  });
});

describeDevNode('Txpool - Pending EIP-1559 transaction', (context) => {
  let txHash: string;
  before('Setup: Create transaction', async () => {
    const rawTx = await createTransaction(context, {
      to: TEST_CONTROLLERS[1].public,
      gas: 21000,
      maxFeePerGas: 2_000_000_000_000,
      maxPriorityFeePerGas: 1_000_000_000,
    });
    txHash = await customWeb3Request(context.web3, 'eth_sendRawTransaction', [rawTx]);
  });

  it('should show the same transaction as eth_getTransactionByHash in txpool content', async function () {
    const content = await customWeb3Request(context.web3, 'txpool_content', []);
    const tx = content.pending['0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac']['0x0'];
    expect(tx).to.include({
      type: '0x2',
      hash: txHash,
      maxFeePerGas: '0x' + (2_000_000_000_000).toString(16),
      maxPriorityFeePerGas: '0x' + (1_000_000_000).toString(16),
    });
    expect(tx).to.deep.equal(await customWeb3Request(context.web3, 'eth_getTransactionByHash', [txHash]));
  });

  it('should price it at its max fee in txpool inspect', async function () {
    const inspect = await customWeb3Request(context.web3, 'txpool_inspect', []);
    expect(inspect.pending['0xf24ff3a9cf04c71dbc94d0b566f7a27b94566cac']['0x0'])
      .to.equal('0x3cd0a705a2dc65e5b1e1205896baa2be8a07c6e0: 0 wei + 21000 gas x 2000000000000 wei');
  });
}, false, 'EIP1559');
