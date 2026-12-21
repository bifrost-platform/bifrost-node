import { expect } from 'chai';
import { ethers } from 'ethers';

import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { createTransaction } from '../transactions';

const PQ_ACCOUNT_ADDRESS = '0x0000000000000000000000000000000000000A00';

const PQ_ACCOUNT = new ethers.Interface([
  'function registerKeys((uint8 scheme, uint8 role, bytes publicKey, bytes popSig)[] keys)',
  'function setKey(uint8 scheme, uint8 role, bytes publicKey, bytes popSig, uint8 authScheme, bytes authSig)',
  'function getAccount(address account) view returns (uint8[] schemes, uint8[] roles, bool ecdsaDisabled, uint32 nonce)',
  'function getKey(address account, uint8 scheme) view returns (bytes)',
]);

const ML_DSA_65 = 1;
const ROUTINE = 0;

// pallet-pq-account: 9-byte account header + 2-byte length prefix + 1,952-byte public key,
// charged as EVM storage gas at GasLimitStorageGrowthRatio (146 gas/byte).
const ONE_ML_DSA_KEY_STORAGE_GAS = 1_963n * 146n;

// Forwards its calldata to the PqAccount precompile and propagates a revert.
//
// Runtime (31 bytes = 0x1f):
//   [0]  CALLDATASIZE / PUSH1 0 / PUSH1 0 / CALLDATACOPY   → mem[0..] = calldata
//   [6]  PUSH1 0 (retSize) / PUSH1 0 (retOffset) / CALLDATASIZE (argsSize)
//   [11] PUSH1 0 (argsOffset) / PUSH1 0 (value) / PUSH2 0x0a00 / GAS / CALL
//   [20] ISZERO / PUSH1 0x19 / JUMPI                        → jump to [25] if the call failed
//   [24] STOP
//   [25] JUMPDEST / PUSH1 0 / PUSH1 0 / REVERT
//
// Constructor (12 bytes = 0x0c): CODECOPY runtime, RETURN it.
const FORWARDER_BYTECODE =
  '0x' +
  '601f600c600039601f6000f3' +
  '36600060003760006000366000600061' + '0a00' + '5af1' +
  '15601957' + '00' + '5b60006000fd';

function u32le(value: number): Uint8Array {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, value, true);
  return out;
}

function popMessage(genesis: Uint8Array, account: string): Uint8Array {
  return ethers.getBytes(ethers.concat([
    ethers.toUtf8Bytes('bifrost/pq-account/pop/v1'), genesis, account,
  ]));
}

// `set` action, SCALE-encoded: 0x00 ‖ scheme ‖ role ‖ keccak256(publicKey).
function setKeyAuthMessage(
  genesis: Uint8Array,
  account: string,
  nonce: number,
  scheme: number,
  role: number,
  publicKey: Uint8Array,
): Uint8Array {
  return ethers.getBytes(ethers.concat([
    ethers.toUtf8Bytes('bifrost/pq-account/auth/v1'),
    genesis,
    account,
    u32le(nonce),
    new Uint8Array([0, scheme, role]),
    ethers.keccak256(publicKey),
  ]));
}

async function getAccount(context: INodeContext, account: string) {
  const out = await context.ethers.call({
    to: PQ_ACCOUNT_ADDRESS,
    data: PQ_ACCOUNT.encodeFunctionData('getAccount', [account]),
  });
  const [schemes, roles, ecdsaDisabled, nonce] = PQ_ACCOUNT.decodeFunctionResult('getAccount', out);
  return {
    schemes: Array.from(schemes, Number),
    roles: Array.from(roles, Number),
    ecdsaDisabled,
    nonce: Number(nonce),
  };
}

async function getKey(context: INodeContext, account: string, scheme: number): Promise<string> {
  const out = await context.ethers.call({
    to: PQ_ACCOUNT_ADDRESS,
    data: PQ_ACCOUNT.encodeFunctionData('getKey', [account, scheme]),
  });
  return PQ_ACCOUNT.decodeFunctionResult('getKey', out)[0];
}

async function sendTx(
  context: INodeContext,
  sender: { public: string, private: string },
  to: string | undefined,
  data: string,
) {
  const raw = await createTransaction(context, {
    from: sender.public,
    privateKey: sender.private,
    to,
    data,
    gas: 3_000_000,
    gasPrice: 1_000_000_000_000,
    value: '0x0',
  });
  const { txResults } = await context.createBlock({ transactions: [raw] });
  const hash = txResults[0] as string;
  expect(hash, `tx rejected by pool: ${JSON.stringify(txResults[0])}`).to.match(/^0x/);
  return context.web3.eth.getTransactionReceipt(hash);
}

describeDevNode('precompile_pq_account - EOA key registration', (context) => {
  const dorothy = TEST_CONTROLLERS[3];
  const routine = ml_dsa65.keygen(new Uint8Array(32).fill(1));
  const replacement = ml_dsa65.keygen(new Uint8Array(32).fill(2));
  let genesis: Uint8Array;

  before(async () => {
    genesis = context.polkadotApi.genesisHash.toU8a();
  });

  it('registers a key from an EOA and charges its storage as gas only', async function () {
    this.timeout(60000);
    const popSig = ml_dsa65.sign(popMessage(genesis, dorothy.public), routine.secretKey);
    const data = PQ_ACCOUNT.encodeFunctionData('registerKeys', [
      [[ML_DSA_65, ROUTINE, routine.publicKey, popSig]],
    ]);

    const balanceBefore = await context.web3.eth.getBalance(dorothy.public);
    const receipt = await sendTx(context, dorothy, PQ_ACCOUNT_ADDRESS, data);
    expect(receipt.status).to.equal(1n);
    expect(receipt.gasUsed >= ONE_ML_DSA_KEY_STORAGE_GAS).to.equal(true, `gasUsed ${receipt.gasUsed}`);

    // The gas fee is the only debit: the native storage charge is not taken on this path.
    const balanceAfter = await context.web3.eth.getBalance(dorothy.public);
    expect(balanceBefore - balanceAfter).to.equal(receipt.gasUsed * receipt.effectiveGasPrice!);

    expect(await getAccount(context, dorothy.public)).to.deep.equal({
      schemes: [ML_DSA_65], roles: [ROUTINE], ecdsaDisabled: false, nonce: 0,
    });
    expect(await getKey(context, dorothy.public, ML_DSA_65)).to.equal(ethers.hexlify(routine.publicKey));
  });

  it('replaces the key with an authSig, and a replayed authSig reverts', async function () {
    this.timeout(60000);
    const popSig = ml_dsa65.sign(popMessage(genesis, dorothy.public), replacement.secretKey);
    const authSig = ml_dsa65.sign(
      setKeyAuthMessage(genesis, dorothy.public, 0, ML_DSA_65, ROUTINE, replacement.publicKey),
      routine.secretKey,
    );
    const data = PQ_ACCOUNT.encodeFunctionData('setKey', [
      ML_DSA_65, ROUTINE, replacement.publicKey, popSig, ML_DSA_65, authSig,
    ]);

    expect((await sendTx(context, dorothy, PQ_ACCOUNT_ADDRESS, data)).status).to.equal(1n);
    expect(await getKey(context, dorothy.public, ML_DSA_65)).to.equal(ethers.hexlify(replacement.publicKey));
    expect((await getAccount(context, dorothy.public)).nonce).to.equal(1);

    // Same call again: the nonce moved on, so the approval no longer verifies.
    expect((await sendTx(context, dorothy, PQ_ACCOUNT_ADDRESS, data)).status).to.equal(0n);
    expect((await getAccount(context, dorothy.public)).nonce).to.equal(1);
  });
});

describeDevNode('precompile_pq_account - contract callers', (context) => {
  const baltathar = TEST_CONTROLLERS[1];

  it('reverts when a contract changes keys', async function () {
    this.timeout(60000);
    const deploy = await sendTx(context, baltathar, undefined, FORWARDER_BYTECODE);
    expect(deploy.status).to.equal(1n);
    const forwarder = deploy.contractAddress!;

    const genesis = context.polkadotApi.genesisHash.toU8a();
    const key = ml_dsa65.keygen(new Uint8Array(32).fill(3));
    const popSig = ml_dsa65.sign(popMessage(genesis, forwarder), key.secretKey);
    const data = PQ_ACCOUNT.encodeFunctionData('registerKeys', [
      [[ML_DSA_65, ROUTINE, key.publicKey, popSig]],
    ]);

    expect((await sendTx(context, baltathar, forwarder, data)).status).to.equal(0n);
    expect((await getAccount(context, forwarder)).schemes).to.deep.equal([]);
  });
});
