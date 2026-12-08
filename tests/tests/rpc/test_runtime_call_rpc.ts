import { expect } from 'chai';

import { customWeb3Request } from '../providers';
import { describeDevNode, INodeContext } from '../set_dev_node';

const UNSAFE = /RPC call is unsafe to be called externally/;

async function rpc(context: INodeContext, method: string, params: any[]): Promise<{ result?: any, error?: string }> {
  return customWeb3Request(context.web3, method, params).then(
    (result) => ({ result }),
    (e) => ({ error: String(e?.message ?? e) }),
  );
}

// Runtime calls whose cost the caller controls. A runtime can only cap them for its own blocks,
// so the generic call RPCs treat them as unsafe.
const UNBOUNDED = [
  'EthereumRuntimeRPCApi_create',
  'EthereumRuntimeRPCApi_call',
  'DebugRuntimeApi_trace_call',
  'Core_initialize_block',
  'Core_execute_block',
  'BlockBuilder_apply_extrinsic',
];

// `--rpc-methods=safe` gives the localhost test client the access of an external one.
describeDevNode('Runtime call RPCs - safe methods only', (context) => {
  it('state_call rejects EVM and block execution runtime calls', async function () {
    for (const method of UNBOUNDED) {
      expect((await rpc(context, 'state_call', [method, '0x'])).error, method).to.match(UNSAFE);
    }
  });

  it('archive_v1_call rejects them too', async function () {
    const genesisHash = (await context.polkadotApi.rpc.chain.getBlockHash(0)).toHex();
    const res = await rpc(context, 'archive_v1_call', [genesisHash, 'EthereumRuntimeRPCApi_create', '0x']);
    expect(res.error).to.match(UNSAFE);
  });

  it('other runtime calls and the Ethereum RPC still work', async function () {
    expect((await rpc(context, 'state_call', ['Core_version', '0x'])).result).to.match(/^0x[0-9a-f]+$/);
    const call = await rpc(context, 'eth_call', [{ to: '0x0000000000000000000000000000000000000000', data: '0x' }, 'latest']);
    expect(call).to.deep.equal({ result: '0x' });
  });
}, false, 'Legacy', ['--rpc-methods=safe', '--state-pruning=archive']);

describeDevNode('Runtime call RPCs - unsafe methods allowed', (context) => {
  it('state_call serves EVM runtime calls', async function () {
    const chainId = Buffer.alloc(8);
    chainId.writeBigUInt64LE(BigInt(await context.web3.eth.getChainId()));
    const res = await rpc(context, 'state_call', ['EthereumRuntimeRPCApi_chain_id', '0x']);
    expect(res).to.deep.equal({ result: '0x' + chainId.toString('hex') });
  });
});
