import { expect } from 'chai';
import { ethers } from 'ethers';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { createTransaction } from '../transactions';

// contracts/TraceTest.sol
const TRACE_TEST_BYTECODE = '0x6080604052348015600e575f5ffd5b506104348061001c5f395ff3fe608060405234801561000f575f5ffd5b506004361061004a575f3560e01c80633fa4f2451461004e57806358843b361461006c5780636057361d1461009c578063a9cc4718146100cc575b5f5ffd5b6100566100d6565b6040516100639190610202565b60405180910390f35b610086600480360381019061008191906102b4565b6100db565b6040516100939190610202565b60405180910390f35b6100b660048036038101906100b191906102f2565b61015d565b6040516100c39190610202565b60405180910390f35b6100d46101af565b005b5f5481565b5f8273ffffffffffffffffffffffffffffffffffffffff16636057361d836040518263ffffffff1660e01b81526004016101159190610202565b6020604051808303815f875af1158015610131573d5f5f3e3d5ffd5b505050506040513d601f19601f820116820180604052508101906101559190610331565b905092915050565b5f815f819055507fc6d8c0af6d21f291e7c359603aa97e0ed500f04db6e983b9fce75a91c6b8da6b826040516101939190610202565b60405180910390a16001826101a89190610389565b9050919050565b6040517f08c379a00000000000000000000000000000000000000000000000000000000081526004016101e190610416565b60405180910390fd5b5f819050919050565b6101fc816101ea565b82525050565b5f6020820190506102155f8301846101f3565b92915050565b5f5ffd5b5f73ffffffffffffffffffffffffffffffffffffffff82169050919050565b5f6102488261021f565b9050919050565b5f6102598261023e565b9050919050565b6102698161024f565b8114610273575f5ffd5b50565b5f8135905061028481610260565b92915050565b610293816101ea565b811461029d575f5ffd5b50565b5f813590506102ae8161028a565b92915050565b5f5f604083850312156102ca576102c961021b565b5b5f6102d785828601610276565b92505060206102e8858286016102a0565b9150509250929050565b5f602082840312156103075761030661021b565b5b5f610314848285016102a0565b91505092915050565b5f8151905061032b8161028a565b92915050565b5f602082840312156103465761034561021b565b5b5f6103538482850161031d565b91505092915050565b7f4e487b71000000000000000000000000000000000000000000000000000000005f52601160045260245ffd5b5f610393826101ea565b915061039e836101ea565b92508282019050808211156103b6576103b561035c565b5b92915050565b5f82825260208201905092915050565b7f5472616365546573743a206661696c65640000000000000000000000000000005f82015250565b5f6104006011836103bc565b915061040b826103cc565b602082019050919050565b5f6020820190508181035f83015261042d816103f4565b905091905056';
const TRACE_TEST = new ethers.Interface([
  'function store(uint256 v) returns (uint256)',
  'function forward(address target, uint256 v) returns (uint256)',
  'function fail()',
  'function value() view returns (uint256)',
]);
const STORED_TOPIC = ethers.id('Stored(uint256)');

const alith = TEST_CONTROLLERS[0].public.toLowerCase();
const baltathar = TEST_CONTROLLERS[1];

const word = (n: number) => ethers.AbiCoder.defaultAbiCoder().encode(['uint256'], [n]);
const hex = (n: bigint | number) => '0x' + n.toString(16);

async function rpcError(context: INodeContext, method: string, params: any[]): Promise<string> {
  return customWeb3Request(context.web3, method, params).then(
    () => 'no error',
    (e) => String(e?.message ?? e),
  );
}

describeDevNode('Tracing - debug_* and trace_*', (context) => {
  let a: { address: string, hash: string };
  let b: { address: string, hash: string };
  // One block: failTx (baltathar calls a.fail()), then forwardTx (alith calls a.forward(b, 7), which
  // calls b.store(7)). forwardTx comes second so it checks gasUsed past a block's first transaction.
  let forwardTx: string;
  let failTx: string;
  let forwardGasUsed: string;
  let failGasUsed: string;
  let block: { number: number, hash: string };

  async function deploy() {
    const raw = await createTransaction(context, { data: TRACE_TEST_BYTECODE, gas: 1_000_000 });
    const { txResults } = await context.createBlock({ transactions: [raw] });
    const receipt = await context.web3.eth.getTransactionReceipt(txResults[0] as string);
    return { address: receipt.contractAddress!.toLowerCase(), hash: txResults[0] as string };
  }

  before('deploy two TraceTest contracts and seal a block with a revert and a nested call', async function () {
    a = await deploy();
    b = await deploy();
    const forward = await createTransaction(context, {
      to: a.address,
      data: TRACE_TEST.encodeFunctionData('forward', [b.address, 7]),
      gas: 200_000,
    });
    const fail = await createTransaction(context, {
      from: baltathar.public,
      privateKey: baltathar.private,
      to: a.address,
      data: TRACE_TEST.encodeFunctionData('fail'),
      gas: 100_000,
    });
    // Sent one by one so the pool keeps this order in the block; createBlock sends them concurrently.
    failTx = await customWeb3Request(context.web3, 'eth_sendRawTransaction', [fail]);
    forwardTx = await customWeb3Request(context.web3, 'eth_sendRawTransaction', [forward]);
    await context.createBlock();

    const forwardReceipt = await context.web3.eth.getTransactionReceipt(forwardTx);
    const failReceipt = await context.web3.eth.getTransactionReceipt(failTx);
    expect(forwardReceipt.status).to.equal(1n);
    expect(failReceipt.status).to.equal(0n);
    expect(failReceipt.blockHash).to.equal(forwardReceipt.blockHash);
    expect([failReceipt.transactionIndex, forwardReceipt.transactionIndex]).to.deep.equal([0n, 1n]);
    forwardGasUsed = hex(forwardReceipt.gasUsed);
    failGasUsed = hex(failReceipt.gasUsed);
    block = { number: Number(forwardReceipt.blockNumber), hash: forwardReceipt.blockHash as string };
  });

  describe('debug_*', () => {
    it('debug_traceTransaction steps through every opcode with storage, memory and stack', async function () {
      const trace = await customWeb3Request(context.web3, 'debug_traceTransaction', [forwardTx]);
      expect(trace.returnValue).to.equal(word(8).slice(2));

      const steps: any[] = trace.structLogs;
      expect(steps[0]).to.include({ depth: 1, pc: 0, op: 'PUSH1' });
      for (const step of steps) expect(step).to.include.keys('memory', 'stack', 'storage');

      // b.store(7) runs one level down, after a's CALL, and its SSTORE shows on the next step.
      const call = steps.findIndex((s) => s.op === 'CALL');
      const sstore = steps.findIndex((s) => s.op === 'SSTORE');
      expect(steps[call].depth).to.equal(1);
      expect(steps[call + 1].depth).to.equal(2);
      expect(steps[sstore].depth).to.equal(2);
      expect(steps[sstore + 1].storage).to.deep.equal({ [ethers.zeroPadValue('0x00', 32)]: word(7) });
      expect(steps.some((s) => s.op === 'LOG1' && s.depth === 2)).to.be.true;
    });

    it('debug_traceTransaction drops storage, memory and stack when disabled', async function () {
      const full = await customWeb3Request(context.web3, 'debug_traceTransaction', [forwardTx]);
      const trace = await customWeb3Request(context.web3, 'debug_traceTransaction', [
        forwardTx, { disableStorage: true, disableMemory: true, disableStack: true },
      ]);
      expect(trace.structLogs).to.have.lengthOf(full.structLogs.length);
      for (const step of trace.structLogs) expect(step).to.not.have.any.keys('memory', 'stack', 'storage');
    });

    it('callTracer returns the call tree, with logs when asked', async function () {
      const trace = await customWeb3Request(context.web3, 'debug_traceTransaction', [
        forwardTx, { tracer: 'callTracer', tracerConfig: { withLog: true } },
      ]);
      expect(trace).to.include({
        type: 'CALL',
        from: alith,
        to: a.address,
        input: TRACE_TEST.encodeFunctionData('forward', [b.address, 7]),
        output: word(8),
        value: '0x0',
        gasUsed: forwardGasUsed,
      });
      expect(trace).to.not.have.property('logs');
      expect(trace.calls).to.have.lengthOf(1);
      const [inner] = trace.calls;
      expect(inner).to.include({
        type: 'CALL',
        from: a.address,
        to: b.address,
        input: TRACE_TEST.encodeFunctionData('store', [7]),
        output: word(8),
      });
      expect(inner).to.not.have.property('calls');
      expect(inner.logs).to.have.lengthOf(1);
      expect(inner.logs[0]).to.include({ address: b.address, data: word(7) });
      expect(inner.logs[0].topics).to.deep.equal([STORED_TOPIC]);

      const withoutLogs = await customWeb3Request(context.web3, 'debug_traceTransaction', [forwardTx, { tracer: 'callTracer' }]);
      expect(withoutLogs.calls[0]).to.not.have.property('logs');
    });

    it('callTracer reports a reverted transaction', async function () {
      const trace = await customWeb3Request(context.web3, 'debug_traceTransaction', [failTx, { tracer: 'callTracer' }]);
      expect(trace).to.include({
        type: 'CALL',
        from: baltathar.public.toLowerCase(),
        to: a.address,
        input: TRACE_TEST.encodeFunctionData('fail'),
        error: 'execution reverted',
        gasUsed: failGasUsed,
      });
      expect(trace).to.not.have.property('calls');
    });

    it('debug_traceBlockByNumber and debug_traceBlockByHash trace each transaction of the block in order', async function () {
      const byNumber = await customWeb3Request(context.web3, 'debug_traceBlockByNumber', [hex(block.number), { tracer: 'callTracer' }]);
      const byHash = await customWeb3Request(context.web3, 'debug_traceBlockByHash', [block.hash, { tracer: 'callTracer' }]);
      expect(byHash).to.deep.equal(byNumber);
      expect(byNumber.map((t: any) => t.txHash)).to.deep.equal([failTx, forwardTx]);

      const expected = [];
      for (const hash of [failTx, forwardTx]) {
        expected.push(await customWeb3Request(context.web3, 'debug_traceTransaction', [hash, { tracer: 'callTracer' }]));
      }
      expect(byNumber.map((t: any) => t.result)).to.deep.equal(expected);
      expect(byNumber[1].result.gasUsed).to.equal(forwardGasUsed);
    });

    it('debug_traceBlockByNumber needs the callTracer', async function () {
      expect(await rpcError(context, 'debug_traceBlockByNumber', [hex(block.number)])).to.match(/only support callList mode/);
    });

    it('debug_traceCall traces a call without changing state', async function () {
      const trace = await customWeb3Request(context.web3, 'debug_traceCall', [
        { from: alith, to: a.address, data: TRACE_TEST.encodeFunctionData('forward', [b.address, 9]) },
        'latest',
        { tracer: 'callTracer' },
      ]);
      expect(trace).to.include({ type: 'CALL', from: alith, to: a.address, output: word(10) });
      expect(trace.calls).to.have.lengthOf(1);
      expect(trace.calls[0]).to.include({ to: b.address, input: TRACE_TEST.encodeFunctionData('store', [9]), output: word(10) });

      const value = await context.web3.eth.call({ to: b.address, data: TRACE_TEST.encodeFunctionData('value') });
      expect(value).to.equal(word(7));
    });

    it('debug_traceCall caps the gas limit like eth_call', async function () {
      const maxGas = BigInt((await context.web3.eth.getBlock('latest')).gasLimit) * 10n;
      const traceCall = (gas: bigint) => [
        { from: alith, to: b.address, gas: hex(gas), data: TRACE_TEST.encodeFunctionData('value') },
        'latest',
        { tracer: 'callTracer' },
      ];
      expect(await rpcError(context, 'debug_traceCall', traceCall(maxGas + 1n))).to.match(/provided gas limit is too high/);
      const trace = await customWeb3Request(context.web3, 'debug_traceCall', traceCall(maxGas));
      expect(trace).to.include({ type: 'CALL', to: b.address });
    });

    it('rejects JavaScript tracers other than Blockscout', async function () {
      const err = await rpcError(context, 'debug_traceTransaction', [forwardTx, { tracer: '{ result: function () { return 1; } }' }]);
      expect(err).to.match(/javascript based tracing is not available/);
    });
  });

  describe('trace_*', () => {
    it('trace_transaction returns one trace per call frame', async function () {
      const traces = await customWeb3Request(context.web3, 'trace_transaction', [forwardTx]);
      expect(traces).to.have.lengthOf(2);
      const common = { blockHash: block.hash, blockNumber: block.number, transactionHash: forwardTx, transactionPosition: 1 };

      expect(traces[0]).to.deep.include({ ...common, type: 'call', subtraces: 1, traceAddress: [] });
      expect(traces[0].action).to.include({
        callType: 'call',
        from: alith,
        to: a.address,
        input: TRACE_TEST.encodeFunctionData('forward', [b.address, 7]),
        value: '0x0',
      });
      expect(traces[0].result).to.deep.equal({ gasUsed: forwardGasUsed, output: word(8) });

      expect(traces[1]).to.deep.include({ ...common, type: 'call', subtraces: 0, traceAddress: [0] });
      expect(traces[1].action).to.include({ callType: 'call', from: a.address, to: b.address });
      expect(traces[1].result.output).to.equal(word(8));
    });

    it('trace_transaction reports a contract creation', async function () {
      const traces = await customWeb3Request(context.web3, 'trace_transaction', [a.hash]);
      expect(traces).to.have.lengthOf(1);
      expect(traces[0]).to.deep.include({ type: 'create', transactionHash: a.hash, traceAddress: [] });
      expect(traces[0].action).to.include({ creationMethod: 'create', from: alith, init: TRACE_TEST_BYTECODE });
      expect(traces[0].result).to.include({ address: a.address, code: await context.web3.eth.getCode(a.address) });
    });

    it('trace_transaction reports a revert', async function () {
      const traces = await customWeb3Request(context.web3, 'trace_transaction', [failTx]);
      expect(traces).to.have.lengthOf(1);
      expect(traces[0]).to.deep.include({ type: 'call', error: 'Reverted', transactionHash: failTx, transactionPosition: 0 });
      expect(traces[0]).to.not.have.property('result');
    });

    it('trace_block returns the traces of every transaction in the block', async function () {
      const traces = await customWeb3Request(context.web3, 'trace_block', [hex(block.number)]);
      const expected = [
        ...(await customWeb3Request(context.web3, 'trace_transaction', [failTx])),
        ...(await customWeb3Request(context.web3, 'trace_transaction', [forwardTx])),
      ];
      expect(traces).to.deep.equal(expected);
    });

    it('trace_filter returns the traces of a block range, filtered by sender and recipient', async function () {
      const range = { fromBlock: '0x1', toBlock: hex(block.number) };
      const all = await customWeb3Request(context.web3, 'trace_filter', [range]);
      const expected = [];
      for (const hash of [a.hash, b.hash, failTx, forwardTx]) {
        expected.push(...(await customWeb3Request(context.web3, 'trace_transaction', [hash])));
      }
      expect(all).to.deep.equal(expected);

      const toB = await customWeb3Request(context.web3, 'trace_filter', [{ ...range, toAddress: [b.address] }]);
      expect(toB).to.deep.equal([expected[4]]);
      const fromBaltathar = await customWeb3Request(context.web3, 'trace_filter', [{ ...range, fromAddress: [baltathar.public] }]);
      expect(fromBaltathar).to.deep.equal([expected[2]]);

      const page = await customWeb3Request(context.web3, 'trace_filter', [{ ...range, after: 1, count: 2 }]);
      expect(page).to.deep.equal(expected.slice(1, 3));
    });

    it('trace_filter rejects a count over --ethapi-trace-max-count and the pending tag', async function () {
      expect(await rpcError(context, 'trace_filter', [{ fromBlock: '0x1', toBlock: 'latest', count: 501 }]))
        .to.match(/count \(501\) can't be greater than maximum \(500\)/);
      expect(await rpcError(context, 'trace_filter', [{ fromBlock: 'pending', toBlock: 'pending' }]))
        .to.match(/'pending' is not supported/);
    });
  });
});
