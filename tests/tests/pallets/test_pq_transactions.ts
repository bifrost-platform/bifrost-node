import { expect } from 'chai';

import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';
import { Keyring } from '@polkadot/api';
import { compactFromU8a, compactToU8a, hexToU8a, stringToU8a, u8aConcat, u8aToHex } from '@polkadot/util';
import { blake2AsU8a } from '@polkadot/util-crypto';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { customWeb3Request } from '../providers';

const ML_DSA_65 = 1;
// Extrinsic v5 general transaction: type bits 0b01, version 5.
const GENERAL_V5 = 0x45;
// pallet-pq-account's pipeline: VerifyPqSignature, then the extensions of a v4 transaction.
const PQ_EXTENSION_VERSION = 1;

interface PqSigner {
  address: string;
  secretKey: Uint8Array;
}

function u32le(value: number): Uint8Array {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, value, true);
  return out;
}

/**
 * Encodes `call` as a PQ-signed transaction. The ML-DSA key signs
 * `"bifrost/pq-account/tx/v1" ‖ account ‖ blake2_256(version ‖ call ‖ explicit ‖ implicit)`;
 * explicit and implicit are the data of the extensions after VerifyPqSignature, in order:
 * immortal era, nonce, tip, metadata-hash mode off; spec version, transaction version, genesis
 * hash (CheckGenesis), genesis hash (the immortal era's block) and no metadata hash.
 */
function pqTransaction(
  context: INodeContext,
  signer: PqSigner,
  call: Uint8Array,
  nonce: number,
): string {
  const api = context.polkadotApi;
  const genesis = api.genesisHash.toU8a();
  const explicit = u8aConcat([0], compactToU8a(nonce), compactToU8a(0), [0]);
  const implicit = u8aConcat(
    u32le(api.runtimeVersion.specVersion.toNumber()),
    u32le(api.runtimeVersion.transactionVersion.toNumber()),
    genesis,
    genesis,
    [0],
  );
  const implicationHash = blake2AsU8a(u8aConcat([PQ_EXTENSION_VERSION], call, explicit, implicit), 256);
  const account = hexToU8a(signer.address);
  const signature = ml_dsa65.sign(
    u8aConcat(stringToU8a('bifrost/pq-account/tx/v1'), account, implicationHash),
    signer.secretKey,
  );
  const body = u8aConcat(
    [GENERAL_V5, PQ_EXTENSION_VERSION],
    account,
    [ML_DSA_65],
    compactToU8a(signature.length),
    signature,
    explicit,
    call,
  );
  return u8aToHex(u8aConcat(compactToU8a(body.length), body));
}

// Raw RPC throughout: polkadot.js does not decode extension-version-1 general transactions.
function submit(context: INodeContext, extrinsic: string): Promise<string> {
  return customWeb3Request(context.web3, 'author_submitExtrinsic', [extrinsic]) as Promise<string>;
}

/** The pool's reason for rejecting `extrinsic`. */
async function rejection(context: INodeContext, extrinsic: string): Promise<string> {
  try {
    await submit(context, extrinsic);
  } catch (e: any) {
    return `${e.message} ${JSON.stringify(e.data ?? e.cause ?? '')}`;
  }
  return expect.fail('the pool accepted it');
}

async function nonceOf(context: INodeContext, address: string): Promise<number> {
  return (await context.polkadotApi.query.system.account(address)).nonce.toNumber();
}

async function freeOf(context: INodeContext, address: string): Promise<bigint> {
  return (await context.polkadotApi.query.system.account(address)).data.free.toBigInt();
}

/** Submits `extrinsic`, seals a block, and returns the extrinsic's events (fields by position). */
async function include(context: INodeContext, extrinsic: string) {
  await submit(context, extrinsic);
  const { block } = await context.createBlock();
  const hash = block.hash.toString();
  const body: any = await customWeb3Request(context.web3, 'chain_getBlock', [hash]);
  const index = body.block.extrinsics.indexOf(extrinsic);
  expect(index, 'extrinsic not in the block').to.be.greaterThan(-1);
  const events = await (await context.polkadotApi.at(hash)).query.system.events();
  return events
    .filter(({ phase }) => phase.isApplyExtrinsic && phase.asApplyExtrinsic.toNumber() === index)
    .map(({ event }) => ({ name: `${event.section}.${event.method}`, data: event.data.toJSON() as any[] }));
}

describeDevNode('pallet_pq_account - PQ-signed transactions', (context) => {
  const dorothy = TEST_CONTROLLERS[3];
  const receiver = TEST_CONTROLLERS[4].public;
  const key = ml_dsa65.keygen(new Uint8Array(32).fill(7));
  const signer: PqSigner = { address: dorothy.public, secretKey: key.secretKey };

  before('register an ML-DSA Routine key with the ECDSA key', async function () {
    this.timeout(60000);
    const api = context.polkadotApi;
    const pop = u8aConcat(
      stringToU8a('bifrost/pq-account/pop/v1'),
      api.genesisHash.toU8a(),
      hexToU8a(dorothy.public),
    );
    const pair = new Keyring({ type: 'ethereum' }).addFromUri(dorothy.private);
    await api.tx.pqAccount.registerPqKeys([{
      scheme: 'MlDsa65',
      role: 'Routine',
      public: u8aToHex(key.publicKey),
      popSig: u8aToHex(ml_dsa65.sign(pop, key.secretKey)),
    }]).signAndSend(pair);
    await context.createBlock();
    expect((await api.query.pqAccount.pqAccountOf(dorothy.public) as any).isSome).to.equal(true);
  });

  it('a PQ-signed transfer moves funds, uses one nonce and pays the fee', async function () {
    this.timeout(60000);
    const amount = 10n ** 18n;
    const call = context.polkadotApi.tx.balances.transferKeepAlive(receiver, amount).method.toU8a();
    const [nonce, senderBefore, receiverBefore] = await Promise.all([
      nonceOf(context, dorothy.public), freeOf(context, dorothy.public), freeOf(context, receiver),
    ]);

    const events = await include(context, pqTransaction(context, signer, call, nonce));

    expect(events.map((e) => e.name)).to.include('system.ExtrinsicSuccess');
    // TransactionFeePaid { who, actual_fee, tip }
    const fee = events.find((e) => e.name === 'transactionPayment.TransactionFeePaid')!;
    expect(fee.data[0].toLowerCase()).to.equal(dorothy.public.toLowerCase());
    expect(await freeOf(context, receiver)).to.equal(receiverBefore + amount);
    expect(await freeOf(context, dorothy.public)).to.equal(senderBefore - amount - BigInt(fee.data[1]));
    expect(await nonceOf(context, dorothy.public)).to.equal(nonce + 1);
  });

  it('rejects a replayed or tampered transaction', async function () {
    this.timeout(60000);
    const call = context.polkadotApi.tx.system.remark('0x01').method.toU8a();
    const nonce = await nonceOf(context, dorothy.public);
    const extrinsic = pqTransaction(context, signer, call, nonce);
    await include(context, extrinsic);

    // The nonce is used.
    expect(await rejection(context, extrinsic)).to.match(/outdated/i);

    // A flipped signature byte. The signature follows the length prefix, the 0x45 and version
    // bytes, the account, the scheme and its own 2-byte length.
    const tampered = hexToU8a(pqTransaction(context, signer, call, nonce + 1));
    const [prefix] = compactFromU8a(tampered);
    tampered[prefix + 2 + 20 + 1 + 2 + 100] ^= 1;
    expect(await rejection(context, u8aToHex(tampered))).to.match(/bad signature/i);
  });

  it('charges extension weight for a PQ transaction only', async function () {
    this.timeout(60000);
    const api = context.polkadotApi;
    const tx = api.tx.system.remark('0x01');
    /** Weight (ref time) the runtime gives `extrinsic`: its call's plus its extensions'. */
    const refTimeOf = async (extrinsic: string) => {
      const len = hexToU8a(extrinsic).length;
      const info: string = await customWeb3Request(context.web3, 'state_call', [
        'TransactionPaymentApi_query_info', u8aToHex(u8aConcat(hexToU8a(extrinsic), u32le(len))),
      ]) as any;
      // RuntimeDispatchInfo starts with weight.ref_time.
      return api.createType('Compact<u64>', hexToU8a(info)).toBigInt();
    };
    // An unsigned extrinsic runs no extension: the call's weight alone.
    const callRefTime = await refTimeOf(tx.toHex());

    // ECDSA (extension version 0) transactions count no extension weight, as before.
    const ecdsaInfo = await tx.paymentInfo(new Keyring({ type: 'ethereum' }).addFromUri(dorothy.private));
    expect(ecdsaInfo.weight.refTime.toBigInt()).to.equal(callRefTime);

    // One ML-DSA-65 verify costs a few hundred microseconds.
    const pq = pqTransaction(context, signer, tx.method.toU8a(), await nonceOf(context, dorothy.public));
    const extra = (await refTimeOf(pq)) - callRefTime;
    expect(extra > 100_000_000n).to.equal(true, `extension weight ${extra}`);
  });

  it('creates and calls a contract from a PQ-signed transaction', async function () {
    this.timeout(60000);
    const api = context.polkadotApi;
    const gasPrice = BigInt(await context.web3.eth.getGasPrice());

    // Runtime code: CALLER, PUSH1 0, SSTORE, STOP. Init code copies it out and returns it.
    const init = '0x600580600b6000396000f3' + '3360005500';
    let nonce = await nonceOf(context, dorothy.public);
    const create = api.tx.pqAccount.evmCreate(init, 0, 200_000, gasPrice, null, []).method.toU8a();
    // EvmCreated { account, address, succeeded }
    const created = (await include(context, pqTransaction(context, signer, create, nonce)))
      .find((e) => e.name === 'pqAccount.EvmCreated')!;
    expect(created.data[2]).to.equal(true);
    const address: string = created.data[1];
    expect(await context.web3.eth.getCode(address)).to.equal('0x3360005500');
    // The extrinsic's nonce and the EVM's.
    expect(await nonceOf(context, dorothy.public)).to.equal(nonce + 2);

    nonce += 2;
    const call = api.tx.pqAccount.evmCall(address, '0x', 0, 100_000, gasPrice, null, []).method.toU8a();
    // EvmCalled { account, target, succeeded }
    const called = (await include(context, pqTransaction(context, signer, call, nonce)))
      .find((e) => e.name === 'pqAccount.EvmCalled')!;
    expect(called.data[2]).to.equal(true);
    // The contract stored msg.sender: the PQ-signing account.
    const slot0 = await context.web3.eth.getStorageAt(address, 0);
    expect(BigInt(slot0)).to.equal(BigInt(dorothy.public));
  });
});
