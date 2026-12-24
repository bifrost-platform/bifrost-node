import { expect } from 'chai';
import { ethers } from 'ethers';

import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';
import { slh_dsa_sha2_192s } from '@noble/post-quantum/slh-dsa.js';
import { Keyring } from '@polkadot/api';
import { compactFromU8a, compactToU8a, hexToU8a, stringToU8a, u8aConcat, u8aToHex } from '@polkadot/util';
import { blake2AsU8a } from '@polkadot/util-crypto';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { describeDevNode, INodeContext } from '../set_dev_node';
import { customWeb3Request } from '../providers';
import { createTransaction } from '../transactions';
import { getExtrinsicResult } from '../extrinsics';
import { sleep } from '../utils';

const ML_DSA_65 = 1;
const SLH_DSA_SHA2_192S = 2;
// Extrinsic v5 general transaction: type bits 0b01, version 5.
const GENERAL_V5 = 0x45;
// pallet-pq-transaction's pipeline: VerifyPqSignature, then the extensions of a v4 transaction.
const PQ_EXTENSION_VERSION = 1;

// PQ transactions sent with eth_sendRawTransaction.
const PQ_TX_TYPE = '0x50';
const PQ_VERIFIER_ADDRESS = '0x0000000000000000000000000000000000000A01';
const PQ_VERIFIER = new ethers.Interface([
  'function verify(address signer, bytes32 hash, uint8 scheme, bytes signature) view returns (bool)',
  'function verifyWithKey(bytes publicKey, bytes32 hash, uint8 scheme, bytes signature) view returns (bool)',
]);
const PQ_TRANSACTION_ADDRESS = '0x0000000000000000000000000000000000000A02';
const ECRECOVER_ADDRESS = '0x0000000000000000000000000000000000000001';
const PQ_TRANSACTION = new ethers.Interface([
  'function txExtraGas(uint8 scheme) view returns (uint64)',
  'function initExtraGas(uint8 scheme) view returns (uint64)',
]);
// The design's txExtraGas(ML-DSA-65): verify weight / 6,250 ps per gas + 16 gas × 3,309 bytes.
const ML_DSA_65_EXTRA_GAS = 64_800n + 52_944n;
// The same for SLH-DSA-SHA2-192s: 178,720 + 16 gas × 16,224 bytes.
const SLH_DSA_EXTRA_GAS = 178_720n + 259_584n;
// initExtraGas(ML-DSA-65): 16 gas × 1,952 key bytes + 146 gas × 1,963 stored bytes.
const ML_DSA_65_KEY_GAS = 16n * 1_952n;
const ML_DSA_65_INIT_GAS = ML_DSA_65_KEY_GAS + 146n * 1_963n;

interface PqSigner {
  address: string;
  secretKey: Uint8Array;
  scheme: number;
}

function pqSign(signer: PqSigner, message: Uint8Array): Uint8Array {
  return (signer.scheme === SLH_DSA_SHA2_192S ? slh_dsa_sha2_192s : ml_dsa65).sign(message, signer.secretKey);
}

/** A new PQ account's address: the last 20 bytes of keccak256(domain ‖ scheme ‖ publicKey). */
function pqAddress(scheme: number, publicKey: Uint8Array): string {
  const preimage = ethers.concat([ethers.toUtf8Bytes('pq-account/address/v1'), new Uint8Array([scheme]), publicKey]);
  return ethers.getAddress(ethers.dataSlice(ethers.keccak256(preimage), 12));
}

function u32le(value: number): Uint8Array {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, value, true);
  return out;
}

/**
 * Encodes `call` as a PQ-signed transaction. The ML-DSA key signs
 * `"pq-account/tx/v1" ‖ account ‖ blake2_256(version ‖ call ‖ explicit ‖ implicit)`;
 * explicit and implicit are the data of the extensions after VerifyPqSignature, in order:
 * immortal era, nonce, tip, metadata-hash mode off; spec version, transaction version, genesis
 * hash (CheckGenesis), genesis hash (the immortal era's block) and no metadata hash.
 * A new PQ account's transactions carry `publicKey` after the signature, and sign it too: it is
 * appended to the signed message.
 */
function pqTransaction(
  context: INodeContext,
  signer: PqSigner,
  call: Uint8Array,
  nonce: number,
  publicKey?: Uint8Array,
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
    u8aConcat(stringToU8a('pq-account/tx/v1'), account, implicationHash, publicKey ?? new Uint8Array()),
    signer.secretKey,
  );
  const body = u8aConcat(
    [GENERAL_V5, PQ_EXTENSION_VERSION],
    account,
    [ML_DSA_65],
    compactToU8a(signature.length),
    signature,
    publicKey ? u8aConcat([1], compactToU8a(publicKey.length), publicKey) : [0],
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

interface EthTx {
  chainId: bigint;
  nonce: number;
  maxPriorityFeePerGas: bigint;
  maxFeePerGas: bigint;
  gasLimit: bigint;
  to: string | null;
  value: bigint;
  data: string;
}

/** The envelope's fields before pqSignature: an EIP-1559 transaction's, then from and scheme. */
function envelopeFields(tx: EthTx, signer: PqSigner): ethers.RlpStructuredDataish[] {
  const int = (n: bigint | number) => ethers.toBeArray(n);
  return [
    int(tx.chainId), int(tx.nonce), int(tx.maxPriorityFeePerGas), int(tx.maxFeePerGas),
    int(tx.gasLimit), tx.to ?? '0x', int(tx.value), tx.data, [], signer.address, int(signer.scheme),
  ];
}

/**
 * Signs `tx` as a wallet does and returns the raw envelope for eth_sendRawTransaction:
 * `0x50 ‖ RLP([...fields, pqSignature])`. The PQ key signs
 * `"pq-account/eth-tx/v1" ‖ keccak256(0x50 ‖ RLP(fields))`. A new PQ account's
 * transactions append `publicKey` after the signature, and sign it as the last field;
 * EIP-7702 authorizations come after it, with an empty `publicKey` if there is none.
 */
function pqEthTransaction(
  tx: EthTx,
  signer: PqSigner,
  publicKey?: Uint8Array,
  authorizations: ethers.RlpStructuredDataish[] = [],
): string {
  const fields = envelopeFields(tx, signer);
  const trailing = authorizations.length ? [publicKey ?? '0x', authorizations] : publicKey ? [publicKey] : [];
  const digest = ethers.keccak256(ethers.concat([PQ_TX_TYPE, ethers.encodeRlp([...fields, ...trailing])]));
  const message = ethers.concat([ethers.toUtf8Bytes('pq-account/eth-tx/v1'), digest]);
  const signature = pqSign(signer, ethers.getBytes(message));
  return ethers.concat([PQ_TX_TYPE, ethers.encodeRlp([...fields, signature, ...trailing])]);
}

/**
 * `signer`'s EIP-7702 authorization to delegate to `address`, as an envelope item
 * `[chainId, address, nonce, authority, scheme, signature]`. Its Routine key signs
 * `"pq-account/eth-auth/v1" ‖ keccak256(RLP([chainId, address, nonce, authority, scheme]))`.
 */
function pqAuthorization(chainId: bigint, address: string, nonce: number, signer: PqSigner): ethers.RlpStructuredDataish[] {
  const int = (n: bigint | number) => ethers.toBeArray(n);
  const fields = [int(chainId), address, int(nonce), signer.address, int(signer.scheme)];
  const digest = ethers.keccak256(ethers.encodeRlp(fields));
  const message = ethers.concat([ethers.toUtf8Bytes('pq-account/eth-auth/v1'), digest]);
  return [...fields, pqSign(signer, ethers.getBytes(message))];
}

/** The fields the RPC adds to the transaction object of the envelope `raw`. */
function pqFields(raw: string): Record<string, any> {
  const items = ethers.decodeRlp(ethers.dataSlice(raw, 1)) as any[];
  return {
    pqType: '0x50',
    pqScheme: ethers.toQuantity(items[10]),
    pqSignature: items[11],
    ...(items[12] && items[12] !== '0x' ? { pqPublicKey: items[12] } : {}),
    ...(items[13] ? {
      pqAuthorizationList: items[13].map(([chainId, address, nonce, authority, scheme, signature]: string[]) => ({
        chainId: ethers.toQuantity(chainId),
        address,
        nonce: ethers.toQuantity(nonce),
        authority,
        scheme: ethers.toQuantity(scheme),
        signature,
      })),
    } : {}),
  };
}

/**
 * Seals blocks until the transaction `hash` is in one and returns its receipt. The block that
 * starts a staking round has no room left for transactions, so it may take a second block.
 */
async function seal(context: INodeContext, hash: string): Promise<ethers.TransactionReceipt> {
  for (let blocks = 0; blocks < 2; blocks++) {
    await context.createBlock();
    // Raw RPC: ethers would answer a second request from its cache.
    if (await customWeb3Request(context.web3, 'eth_getTransactionReceipt', [hash])) break;
  }
  return (await context.ethers.getTransactionReceipt(hash))!;
}

/** The `pq*` fields of an RPC object. */
function pqOf(object: any): Record<string, any> {
  return Object.fromEntries(Object.entries(object).filter(([key]) => key.startsWith('pq'))) as any;
}

/** The EIP-1559 transaction a PQ transaction is recorded as: v = 0, r = tag ‖ scheme ‖ from, s = 1. */
function pqRecord(tx: EthTx, signer: PqSigner): ethers.Transaction {
  return ethers.Transaction.from({
    type: 2,
    chainId: tx.chainId,
    nonce: tx.nonce,
    maxPriorityFeePerGas: tx.maxPriorityFeePerGas,
    maxFeePerGas: tx.maxFeePerGas,
    gasLimit: tx.gasLimit,
    to: tx.to,
    value: tx.value,
    data: tx.data,
    accessList: [],
    signature: {
      r: ethers.concat([ethers.toUtf8Bytes('pq-account1'), new Uint8Array([signer.scheme]), signer.address]),
      s: ethers.toBeHex(1, 32),
      yParity: 0,
    },
  });
}

function sendRaw(context: INodeContext, raw: string): Promise<string> {
  return customWeb3Request(context.web3, 'eth_sendRawTransaction', [raw]) as Promise<string>;
}

/** The RPC's reason for rejecting a raw transaction. */
async function rawRejection(context: INodeContext, raw: string): Promise<string> {
  try {
    await sendRaw(context, raw);
  } catch (e: any) {
    return e.message;
  }
  return expect.fail('the node accepted it');
}

// Raw RPC for nonces and balances: ethers caches an identical request for 250 ms, which would
// hide a transaction just sent or sealed.
async function ethNonce(context: INodeContext, address: string, tag = 'latest'): Promise<number> {
  return Number(await customWeb3Request(context.web3, 'eth_getTransactionCount', [address, tag]));
}

async function ethBalance(context: INodeContext, address: string): Promise<bigint> {
  return BigInt(await customWeb3Request(context.web3, 'eth_getBalance', [address, 'latest']) as string);
}

async function extraGasView(context: INodeContext, view: 'txExtraGas' | 'initExtraGas', scheme: number): Promise<bigint> {
  const out = await context.ethers.call({
    to: PQ_TRANSACTION_ADDRESS,
    data: PQ_TRANSACTION.encodeFunctionData(view, [scheme]),
  });
  return PQ_TRANSACTION.decodeFunctionResult(view, out)[0];
}

function txExtraGas(context: INodeContext, scheme: number): Promise<bigint> {
  return extraGasView(context, 'txExtraGas', scheme);
}

/** A new PQ account's key and address, funded with 10 BFC by `funder`'s ECDSA key. */
async function newPqAccount(context: INodeContext, funder: { private: string }, seed: number) {
  const key = ml_dsa65.keygen(new Uint8Array(32).fill(seed));
  const signer: PqSigner = { address: pqAddress(ML_DSA_65, key.publicKey), secretKey: key.secretKey, scheme: ML_DSA_65 };
  const pair = new Keyring({ type: 'ethereum' }).addFromUri(funder.private);
  await context.polkadotApi.tx.balances.transferKeepAlive(signer.address, 10n * 10n ** 18n).signAndSend(pair);
  // A second block if the first started a staking round, which leaves no room for the transfer.
  await context.createBlock();
  if ((await freeOf(context, signer.address)) === 0n) await context.createBlock();
  return { signer, publicKey: key.publicKey };
}

/** The account's PQ keys as [scheme, role] pairs and whether ECDSA is disabled. */
async function pqAccountOf(context: INodeContext, address: string) {
  const header: any = (await context.polkadotApi.query.pqAccount.pqAccountOf(address)).toJSON();
  return header && { keys: header.keys, ecdsaDisabled: header.ecdsaDisabled };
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

/** Registers `owner`'s first PQ key, a Routine key of `signer`'s scheme, with its ECDSA key. */
async function registerRoutineKey(
  context: INodeContext,
  owner: { public: string, private: string },
  signer: PqSigner,
  publicKey: Uint8Array,
) {
  const api = context.polkadotApi;
  const pop = u8aConcat(
    stringToU8a('pq-account/pop/v1'),
    api.genesisHash.toU8a(),
    hexToU8a(owner.public),
  );
  const pair = new Keyring({ type: 'ethereum' }).addFromUri(owner.private);
  await api.tx.pqAccount.registerPqKeys([{
    scheme: signer.scheme === SLH_DSA_SHA2_192S ? 'SlhDsaSha2_192s' : 'MlDsa65',
    role: 'Routine',
    public: u8aToHex(publicKey),
    popSig: u8aToHex(pqSign(signer, pop)),
  }]).signAndSend(pair);
  await context.createBlock();
  expect((await api.query.pqAccount.pqAccountOf(owner.public) as any).isSome).to.equal(true);
}

/** Init code that deploys `runtime` (under 256 bytes): copies it out of the code and returns it. */
function initCode(runtime: string): string {
  return ethers.concat(['0x60', ethers.toBeHex(ethers.dataLength(runtime)), '0x80600b6000396000f3', runtime]);
}

/** `eth_subscribe(...params)` on its own websocket; collects the notifications' results. */
async function subscribe(context: INodeContext, params: any[]) {
  const ws = new WebSocket(`ws://127.0.0.1:${context.rpcPort}`);
  const sub = { results: [] as any[], close: () => ws.close() };
  await new Promise<void>((resolve, reject) => {
    ws.onerror = reject;
    ws.onopen = () => ws.send(JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'eth_subscribe', params }));
    ws.onmessage = (msg) => {
      const data = JSON.parse(msg.data as string);
      if (data.id === 1) resolve();
      else if (data.method === 'eth_subscription') sub.results.push(data.params.result);
    };
  });
  return sub;
}

/** The reason `promise` (a submission) failed. */
async function failure(promise: Promise<unknown>): Promise<string> {
  try {
    await promise;
  } catch (e: any) {
    return e.message;
  }
  return expect.fail('it went through');
}

/** What `ecrecover` (address 1) recovers from `account`'s ECDSA signature, or null for nothing. */
async function ecrecover(context: INodeContext, account: { private: string }): Promise<string | null> {
  const hash = ethers.keccak256('0x1234');
  const sig = new ethers.SigningKey(account.private).sign(hash);
  const data = ethers.concat([hash, ethers.zeroPadValue(ethers.toBeHex(sig.v), 32), sig.r, sig.s]);
  const out = await customWeb3Request(context.web3, 'eth_call', [{ to: ECRECOVER_ADDRESS, data }, 'latest']) as string;
  return out === '0x' ? null : ethers.getAddress(ethers.dataSlice(out, 12));
}

/** A raw ECDSA-signed transfer of 1 wei from `account`. */
function ecdsaTransfer(context: INodeContext, account: { public: string, private: string }) {
  return createTransaction(context, {
    from: account.public,
    privateKey: account.private,
    to: TEST_CONTROLLERS[9].public,
    value: '0x1',
    gas: 21_000,
    gasPrice: 1_000_000_000_000,
  });
}

async function waitFor(sub: { results: any[] }, count: number, timeoutMs = 10_000) {
  const end = Date.now() + timeoutMs;
  while (sub.results.length < count && Date.now() < end) await sleep(100);
}

describeDevNode('pallet_pq_account - PQ-signed transactions', (context) => {
  const dorothy = TEST_CONTROLLERS[3];
  const receiver = TEST_CONTROLLERS[4].public;
  const key = ml_dsa65.keygen(new Uint8Array(32).fill(7));
  const signer: PqSigner = { address: dorothy.public, secretKey: key.secretKey, scheme: ML_DSA_65 };

  before('register an ML-DSA Routine key with the ECDSA key', async function () {
    this.timeout(60000);
    await registerRoutineKey(context, dorothy, signer, key.publicKey);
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

  it('a new PQ account starts with its first PQ transaction, which carries its key', async function () {
    this.timeout(60000);
    const { signer: fresh, publicKey } = await newPqAccount(context, TEST_CONTROLLERS[0], 11);
    expect(await pqAccountOf(context, fresh.address)).to.equal(null);
    const amount = 10n ** 18n;
    const call = context.polkadotApi.tx.balances.transferKeepAlive(receiver, amount).method.toU8a();

    // Without its key, the account cannot sign.
    expect(await rejection(context, pqTransaction(context, fresh, call, 0))).to.match(/bad signer|invalid signing address/i);

    const gasPrice = BigInt(await context.web3.eth.getGasPrice());
    const before = await freeOf(context, fresh.address);
    const events = await include(context, pqTransaction(context, fresh, call, 0, publicKey));
    expect(events.map((e) => e.name)).to.include.members(['pqAccount.PqKeySet', 'system.ExtrinsicSuccess']);
    expect(await pqAccountOf(context, fresh.address)).to.deep.equal({ keys: [['MlDsa65', 'Routine']], ecdsaDisabled: true });
    // The fee, and the storage charge of its header and key: 146 gas per byte at the gas price.
    const fee = BigInt(events.find((e) => e.name === 'transactionPayment.TransactionFeePaid')!.data[1]);
    expect(before - (await freeOf(context, fresh.address))).to.equal(amount + fee + 1_963n * 146n * gasPrice);

    // Later transactions need no key.
    const next = await include(context, pqTransaction(context, fresh, call, 1));
    expect(next.map((e) => e.name)).to.include('system.ExtrinsicSuccess');
    expect(await nonceOf(context, fresh.address)).to.equal(2);
  });

  describe('sent with eth_sendRawTransaction', () => {
    let chainId: bigint;
    let gasPrice: bigint;
    let extraGas: bigint;

    /** A transaction from dorothy at her next nonce. */
    async function ethTx(fields: Partial<EthTx>): Promise<EthTx> {
      return {
        chainId,
        nonce: await ethNonce(context, dorothy.public, 'pending'),
        maxPriorityFeePerGas: 0n,
        maxFeePerGas: gasPrice,
        gasLimit: 21_000n + extraGas,
        to: receiver,
        value: 0n,
        data: '0x',
        ...fields,
      };
    }

    /** Sends `tx` signed by `by` (dorothy's ML-DSA key), seals it and returns the receipt. */
    async function sendAndSeal(tx: EthTx, by: PqSigner = signer) {
      const hash = await sendRaw(context, pqEthTransaction(tx, by));
      expect(hash).to.equal(pqRecord(tx, by).hash);
      const receipt = await seal(context, hash);
      expect(receipt.status).to.equal(1);
      return receipt;
    }

    /** Deploys `runtime` from dorothy and returns its address. */
    async function deploy(runtime: string) {
      const init = initCode(runtime);
      const gasLimit = await context.ethers.estimateGas({ from: dorothy.public, data: init }) + extraGas;
      const create = await ethTx({ to: null, data: init, gasLimit });
      await sendAndSeal(create);
      return ethers.getCreateAddress({ from: dorothy.public, nonce: create.nonce });
    }

    /** `address` as a 32-byte word, as a contract returns it. */
    const word = (address: string) => ethers.zeroPadValue(address, 32).toLowerCase();
    // Runtime code: CALLER, PUSH1 0, SSTORE, ADDRESS, PUSH1 0, MSTORE, PUSH1 32, PUSH1 0, RETURN.
    const WALLET = '0x336000553060005260206000f3';
    // Runtime code: CREATE an empty contract and return its address.
    const CREATOR = '0x600060006000f060005260206000f3';

    before(async () => {
      chainId = (await context.ethers.getNetwork()).chainId;
      gasPrice = BigInt(await context.web3.eth.getGasPrice());
      extraGas = await txExtraGas(context, ML_DSA_65);
    });

    it('txExtraGas is the verify plus 16 gas per signature byte', async function () {
      expect(extraGas).to.equal(ML_DSA_65_EXTRA_GAS);
    });

    it('a PQ transfer is pending under its sender, then recorded as an EIP-1559 transaction', async function () {
      this.timeout(60000);
      const tx = await ethTx({ value: 10n ** 18n });
      const [senderBefore, receiverBefore] = await Promise.all([
        ethBalance(context, dorothy.public), ethBalance(context, receiver),
      ]);

      // eth_sendRawTransaction returns the record's EIP-1559 hash.
      const raw = pqEthTransaction(tx, signer);
      const hash = await sendRaw(context, raw);
      const record = pqRecord(tx, signer);
      expect(hash).to.equal(record.hash);

      // Pending: its sender, its PQ fields, and the nonce counted.
      const pending: any = await customWeb3Request(context.web3, 'eth_getTransactionByHash', [hash]);
      expect(pending.blockHash).to.equal(null);
      expect(pending.from.toLowerCase()).to.equal(dorothy.public.toLowerCase());
      expect(pqOf(pending)).to.deep.equal(pqFields(raw));
      expect(await ethNonce(context, dorothy.public, 'pending')).to.equal(tx.nonce + 1);
      const content: any = await customWeb3Request(context.web3, 'txpool_content', []);
      const queued = Object.entries(content.pending)
        .find(([from]) => from.toLowerCase() === dorothy.public.toLowerCase());
      expect(queued, 'not in txpool_content under its sender').to.not.equal(undefined);
      expect((Object.values(queued![1] as any)[0] as any).hash).to.equal(hash);

      await context.createBlock();

      // Mined: an EIP-1559 transaction with the PQ record signature, gasUsed with the extra gas.
      const mined = (await context.ethers.getTransaction(hash))!;
      expect(mined.type).to.equal(2);
      expect(mined.from).to.equal(ethers.getAddress(dorothy.public));
      expect(mined.signature.r).to.equal(record.signature!.r);
      expect(mined.signature.s).to.equal(ethers.toBeHex(1, 32));
      expect(mined.signature.yParity).to.equal(0);
      const block = (await context.ethers.getBlock(mined.blockNumber!))!;
      expect(block.transactions).to.include(hash);
      // The raw objects add the PQ fields: the signature to the transaction, the type to the receipt.
      const minedRaw: any = await customWeb3Request(context.web3, 'eth_getTransactionByHash', [hash]);
      expect(pqOf(minedRaw)).to.deep.equal(pqFields(raw));
      const receiptRaw: any = await customWeb3Request(context.web3, 'eth_getTransactionReceipt', [hash]);
      expect(pqOf(receiptRaw)).to.deep.equal({ pqType: '0x50', pqScheme: '0x1' });

      const receipt = (await context.ethers.getTransactionReceipt(hash))!;
      expect(receipt.status).to.equal(1);
      expect(receipt.from).to.equal(ethers.getAddress(dorothy.public));
      expect(receipt.gasUsed).to.equal(21_000n + extraGas);
      expect(await ethBalance(context, receiver)).to.equal(receiverBefore + tx.value);
      expect(await ethBalance(context, dorothy.public))
        .to.equal(senderBefore - receipt.gasUsed * receipt.gasPrice - tx.value);
      expect(await ethNonce(context, dorothy.public)).to.equal(tx.nonce + 1);

      // Tracing replays it like an Ethereum transaction.
      const call: any = await customWeb3Request(
        context.web3, 'debug_traceTransaction', [hash, { tracer: 'callTracer' }],
      );
      expect([call.from.toLowerCase(), call.to.toLowerCase(), BigInt(call.value)])
        .to.deep.equal([dorothy.public.toLowerCase(), receiver.toLowerCase(), tx.value]);
    });

    it('an SLH-DSA-signed PQ transfer pays the SLH-DSA extra gas', async function () {
      this.timeout(120000);
      const owner = TEST_CONTROLLERS[6];
      const slh = slh_dsa_sha2_192s.keygen(new Uint8Array(72).fill(9));
      const slhSigner: PqSigner = { address: owner.public, secretKey: slh.secretKey, scheme: SLH_DSA_SHA2_192S };
      await registerRoutineKey(context, owner, slhSigner, slh.publicKey);

      const slhExtraGas = await txExtraGas(context, SLH_DSA_SHA2_192S);
      expect(slhExtraGas).to.equal(SLH_DSA_EXTRA_GAS);
      const tx = await ethTx({
        nonce: await ethNonce(context, owner.public, 'pending'),
        value: 10n ** 18n,
        gasLimit: 21_000n + slhExtraGas,
      });
      const [senderBefore, receiverBefore] = await Promise.all([
        ethBalance(context, owner.public), ethBalance(context, receiver),
      ]);

      // The record's r carries scheme 2, so its hash differs from an ML-DSA record's.
      const receipt = await sendAndSeal(tx, slhSigner);
      expect(receipt.from).to.equal(ethers.getAddress(owner.public));
      expect(receipt.gasUsed).to.equal(21_000n + slhExtraGas);
      expect(await ethBalance(context, receiver)).to.equal(receiverBefore + tx.value);
      expect(await ethBalance(context, owner.public))
        .to.equal(senderBefore - receipt.gasUsed * receipt.gasPrice - tx.value);
    });

    it('creates a contract and calls it, with logs, from PQ transactions', async function () {
      this.timeout(60000);
      // Runtime code: CALLER, PUSH1 0, SSTORE, PUSH1 0, PUSH1 0, LOG0, STOP. Init code copies it
      // out and returns it.
      const runtime = '0x3360005560006000a000';
      const init = initCode(runtime);
      const createGas = await context.ethers.estimateGas({ from: dorothy.public, data: init });
      const create = await ethTx({ to: null, data: init, gasLimit: createGas + extraGas });
      const created = await sendAndSeal(create);
      const contract = ethers.getCreateAddress({ from: dorothy.public, nonce: create.nonce });
      expect(created.contractAddress).to.equal(contract);
      expect(await context.ethers.getCode(contract)).to.equal(runtime);

      const callGas = await context.ethers.estimateGas({ from: dorothy.public, to: contract });
      const called = await sendAndSeal(await ethTx({ to: contract, gasLimit: callGas + extraGas }));
      // The contract saw the PQ signer as msg.sender, and its log is in the receipt and eth_getLogs.
      expect(BigInt(await context.ethers.getStorage(contract, 0))).to.equal(BigInt(dorothy.public));
      expect(called.logs.map((log) => log.address)).to.deep.equal([contract]);
      const logs = await context.ethers.getLogs({ address: contract, fromBlock: called.blockNumber });
      expect(logs.map((log) => log.transactionHash)).to.deep.equal([called.hash]);
    });

    it('a new PQ account starts with its first PQ transaction, which carries its key', async function () {
      this.timeout(60000);
      const initGas = await extraGasView(context, 'initExtraGas', ML_DSA_65);
      expect(initGas).to.equal(ML_DSA_65_INIT_GAS);
      const { signer: fresh, publicKey } = await newPqAccount(context, TEST_CONTROLLERS[0], 12);
      const before = await ethBalance(context, fresh.address);

      // A wallet that has not seen the account initialized attaches the key to every
      // transaction; both enter the pool at once, and each one's gas limit covers the init.
      const txs = [0, 1].map((nonce) => ({
        chainId, nonce, maxPriorityFeePerGas: 0n, maxFeePerGas: gasPrice,
        gasLimit: 21_000n + extraGas + initGas, to: receiver, value: 1n, data: '0x',
      }));
      const raws = txs.map((tx) => pqEthTransaction(tx, fresh, publicKey));
      const hashes: string[] = [];
      for (const raw of raws) hashes.push(await sendRaw(context, raw));
      // The key does not change the hash: it is the record's.
      expect(hashes).to.deep.equal(txs.map((tx) => pqRecord(tx, fresh).hash));
      expect(await ethNonce(context, fresh.address, 'pending')).to.equal(2);
      await context.createBlock();

      // The first initializes the account and pays the init; the second, only its key's bytes.
      const receipts = await Promise.all(hashes.map((hash) => context.ethers.getTransactionReceipt(hash)));
      expect(receipts.map((r) => [r!.status, r!.from])).to.deep.equal([[1, fresh.address], [1, fresh.address]]);
      expect(receipts.map((r) => r!.gasUsed)).to.deep.equal([
        21_000n + extraGas + initGas,
        21_000n + extraGas + ML_DSA_65_KEY_GAS,
      ]);
      const spent = receipts.reduce((sum, r) => sum + r!.gasUsed * r!.gasPrice + 1n, 0n);
      expect(await ethBalance(context, fresh.address)).to.equal(before - spent);
      expect(await pqAccountOf(context, fresh.address)).to.deep.equal({ keys: [['MlDsa65', 'Routine']], ecdsaDisabled: true });
      // Each shows the key it carried.
      for (const [i, hash] of hashes.entries()) {
        const tx = await customWeb3Request(context.web3, 'eth_getTransactionByHash', [hash]);
        expect(pqOf(tx)).to.deep.equal(pqFields(raws[i]));
      }
    });

    it('carries EIP-7702 authorizations signed by PQ keys, shown as pqAuthorizationList', async function () {
      this.timeout(60000);
      // Runtime code: CALLER, PUSH1 0, SSTORE, PUSH1 0, PUSH1 0, LOG0, STOP.
      const runtime = '0x3360005560006000a000';
      const init = initCode(runtime);
      const createGas = await context.ethers.estimateGas({ from: dorothy.public, data: init });
      const create = await ethTx({ to: null, data: init, gasLimit: createGas + extraGas });
      await sendAndSeal(create);
      const wallet = ethers.getCreateAddress({ from: dorothy.public, nonce: create.nonce });
      const initGas = await extraGasView(context, 'initExtraGas', ML_DSA_65);

      // A new PQ account, whose ECDSA is off, delegates itself in its first transaction and calls
      // itself: its key is set first, the authorization takes the nonce after the transaction's,
      // and the delegated code runs in the same transaction. The gas limit is set by hand here; the
      // next test estimates it.
      const { signer: fresh, publicKey } = await newPqAccount(context, TEST_CONTROLLERS[0], 13);
      const own = pqEthTransaction({
        chainId, nonce: 0, maxPriorityFeePerGas: 0n, maxFeePerGas: gasPrice,
        gasLimit: 21_000n + 2n * extraGas + initGas + 25_000n + 50_000n, to: fresh.address, value: 0n, data: '0x',
      }, fresh, publicKey, [pqAuthorization(chainId, wallet, 1, fresh)]);
      const ownHash = await sendRaw(context, own);
      await context.createBlock();
      const ownReceipt = (await context.ethers.getTransactionReceipt(ownHash))!;
      expect(ownReceipt.status).to.equal(1);
      const delegation = ethers.concat(['0xef0100', wallet]).toLowerCase();
      // Raw RPC: ethers would answer the second eth_getCode from its cache.
      const code = () => customWeb3Request(context.web3, 'eth_getCode', [fresh.address, 'latest']);
      expect(await code()).to.equal(delegation);
      expect(BigInt(await context.ethers.getStorage(fresh.address, 0))).to.equal(BigInt(fresh.address));
      expect(ownReceipt.logs.map((log) => log.address)).to.deep.equal([fresh.address]);
      expect(await ethNonce(context, fresh.address)).to.equal(2);
      const ownTx = await customWeb3Request(context.web3, 'eth_getTransactionByHash', [ownHash]);
      expect(pqOf(ownTx)).to.deep.equal(pqFields(own));
      expect(pqOf(ownTx).pqAuthorizationList[0].authority).to.equal(fresh.address.toLowerCase());

      // Dorothy sends fresh's next two: a stale nonce, skipped, then one that clears the code.
      const sponsored = pqEthTransaction(
        await ethTx({ gasLimit: 21_000n + 3n * extraGas + 2n * 25_000n }),
        signer,
        undefined,
        [pqAuthorization(chainId, wallet, 1, fresh), pqAuthorization(chainId, ethers.ZeroAddress, 2, fresh)],
      );
      const sponsoredHash = await sendRaw(context, sponsored);
      await context.createBlock();
      expect((await context.ethers.getTransactionReceipt(sponsoredHash))!.status).to.equal(1);
      expect(await code()).to.equal('0x');
      expect(await ethNonce(context, fresh.address)).to.equal(3);
      const sponsoredTx = await customWeb3Request(context.web3, 'eth_getTransactionByHash', [sponsoredHash]);
      expect(pqOf(sponsoredTx)).to.deep.equal(pqFields(sponsored));
    });

    it('eth_estimateGas and eth_call apply the authorizations of a request\'s pqAuthorizationList', async function () {
      this.timeout(60000);
      const wallet = await deploy(WALLET);
      const creator = await deploy(CREATOR);
      const init = initCode(WALLET);
      const initGas = await extraGasView(context, 'initExtraGas', ML_DSA_65);

      // A new PQ account's first transaction delegates it and calls it: the authorization takes
      // the nonce after the transaction's. The request item needs no scheme or signature.
      const { signer: fresh, publicKey } = await newPqAccount(context, TEST_CONTROLLERS[0], 15);
      const item = (nonce: number, chain = chainId, address = wallet) => ({
        chainId: ethers.toQuantity(chain), address, nonce: ethers.toQuantity(nonce), authority: fresh.address,
      });
      const request = (list?: object[], fields: object = { to: fresh.address }) =>
        ({ from: fresh.address, data: '0x', ...fields, ...(list ? { pqAuthorizationList: list } : {}) });
      const estimate = async (list?: object[]) =>
        BigInt(await customWeb3Request(context.web3, 'eth_estimateGas', [request(list)]));
      const call = (list?: object[]) => customWeb3Request(context.web3, 'eth_call', [request(list), 'latest']);

      // Without it, a plain transfer; with it, the wallet code runs, its SSTORE included.
      expect(await estimate()).to.equal(21_000n);
      expect(await call()).to.equal('0x');
      const gas = await estimate([item(1)]);
      expect(gas > 21_000n + 20_000n).to.equal(true);
      expect(await call([item(1)])).to.equal(word(fresh.address));
      // It raises the authority's nonce, as the transaction does: a contract the delegated code
      // creates takes nonce 2 (the transaction's 0, the authorization's 1).
      expect(await call([item(1, chainId, creator)])).to.equal(word(ethers.getCreateAddress({ from: fresh.address, nonce: 2 })));
      // Skipped, as the transaction would skip them: a stale nonce, another chain.
      expect(await call([item(0)])).to.equal('0x');
      expect(await call([item(1, chainId + 1n)])).to.equal('0x');
      // Refused: more than 8 of them, a contract creation.
      expect(await failure(estimate(Array(9).fill(item(1))))).to.include('more than 8');
      const creation = request([item(1)], { data: init });
      expect(await failure(customWeb3Request(context.web3, 'eth_estimateGas', [creation]))).to.include('contract creation');

      // The estimate plus the PQ extra gas, as the README adds it, pays for the transaction. Its
      // pqAuthorizationList, as the RPC will show it, estimates the same.
      const raw = pqEthTransaction({
        chainId, nonce: 0, maxPriorityFeePerGas: 0n, maxFeePerGas: gasPrice,
        gasLimit: gas + extraGas + initGas + 25_000n + extraGas, to: fresh.address, value: 0n, data: '0x',
      }, fresh, publicKey, [pqAuthorization(chainId, wallet, 1, fresh)]);
      expect(await estimate(pqFields(raw).pqAuthorizationList)).to.equal(gas);
      const hash = await sendRaw(context, raw);
      expect((await seal(context, hash)).status).to.equal(1);
      expect(BigInt(await context.ethers.getStorage(fresh.address, 0))).to.equal(BigInt(fresh.address));
    });

    it('eth_estimateGas and eth_call take a standard authorizationList in hex, and a transfer carrying one is not priced as a plain one', async function () {
      this.timeout(60000);
      const wallet = await deploy(WALLET);
      const creator = await deploy(CREATOR);

      // An ECDSA account delegates itself in a transfer to itself: the nonce after the transaction's.
      const authority = new ethers.Wallet(TEST_CONTROLLERS[7].private);
      const nonce = await ethNonce(context, authority.address);
      const { signature } = authority.authorizeSync({ address: wallet, nonce: nonce + 1, chainId });
      // The standard form, as viem and ethers send it, `r` and `s` without leading zeros; and the
      // earlier one.
      const standard = {
        chainId: ethers.toQuantity(chainId), address: wallet, nonce: ethers.toQuantity(nonce + 1),
        yParity: ethers.toQuantity(signature.yParity), r: ethers.toQuantity(signature.r), s: ethers.toQuantity(signature.s),
      };
      const earlier = { ...standard, chainId: Number(chainId), yParity: signature.yParity === 1, r: signature.r, s: signature.s };
      const transfer = { from: authority.address, to: authority.address, data: '0x' };
      expect(BigInt(await customWeb3Request(context.web3, 'eth_estimateGas', [transfer]))).to.equal(21_000n);
      for (const item of [standard, earlier]) {
        const request = { ...transfer, authorizationList: [item] };
        const gas = BigInt(await customWeb3Request(context.web3, 'eth_estimateGas', [request]));
        expect(gas > 21_000n + 20_000n).to.equal(true);
        expect(await customWeb3Request(context.web3, 'eth_call', [request, 'latest'])).to.equal(word(authority.address));
      }

      // The runtime raises the authority's nonce, as pqAuthorizationList does above.
      const created = authority.authorizeSync({ address: creator, nonce: nonce + 1, chainId }).signature;
      const request = {
        ...transfer,
        authorizationList: [{ ...standard, address: creator, yParity: ethers.toQuantity(created.yParity), r: created.r, s: created.s }],
      };
      expect(await customWeb3Request(context.web3, 'eth_call', [request, 'latest']))
        .to.equal(word(ethers.getCreateAddress({ from: authority.address, nonce: nonce + 2 })));
    });

    it('rejects a stale, tampered, unauthorized or underpaid PQ transaction', async function () {
      this.timeout(60000);
      const tx = await ethTx({});
      const raw = pqEthTransaction(tx, signer);
      await sendAndSeal(tx);
      expect(await rawRejection(context, raw)).to.match(/nonce too low/);

      const next = await ethTx({});
      // A flipped byte in the signature, which ends the envelope.
      const tampered = ethers.getBytes(pqEthTransaction(next, signer));
      tampered[tampered.length - 100] ^= 1;
      expect(await rawRejection(context, ethers.hexlify(tampered))).to.match(/invalid sender/);

      // An account without a PQ key, signing with someone else's.
      const stranger = { ...signer, address: TEST_CONTROLLERS[5].public };
      const strangerTx = { ...next, nonce: await ethNonce(context, stranger.address) };
      expect(await rawRejection(context, pqEthTransaction(strangerTx, stranger))).to.match(/unknown error/);

      // Too little gas for the extra gas.
      const underpaid = { ...next, gasLimit: 21_000n + extraGas - 1n };
      expect(await rawRejection(context, pqEthTransaction(underpaid, signer))).to.match(/intrinsic gas too low/);

      expect(await rawRejection(context, '0x50c0')).to.match(/decode transaction failed/);
    });

    it('refuses an ECDSA transaction carrying a PQ record signature', async function () {
      // Without the runtime's check, this recovers to an unfunded address and fails on funds.
      const forged = pqRecord(await ethTx({}), signer);
      expect(await rawRejection(context, forged.serialized)).to.match(/unknown error/);
    });

    it('verify checks a PQ signature by an account\'s Routine key, for an EOA or a contract', async function () {
      this.timeout(60000);
      const hash = ethers.keccak256('0x1234');
      const message = ethers.concat([ethers.toUtf8Bytes('pq-account/msg/v1'), hash]);
      const signature = pqSign(signer, ethers.getBytes(message));
      const verify = async (who: string, digest: string, scheme: number, via = PQ_VERIFIER_ADDRESS) => {
        const data = PQ_VERIFIER.encodeFunctionData('verify', [who, digest, scheme, signature]);
        const out = await context.ethers.call({ to: via, data });
        return PQ_VERIFIER.decodeFunctionResult('verify', out)[0];
      };
      expect(await verify(dorothy.public, hash, ML_DSA_65)).to.equal(true);
      expect(await verify(dorothy.public, ethers.keccak256('0x5678'), ML_DSA_65)).to.equal(false);
      expect(await verify(receiver, hash, ML_DSA_65)).to.equal(false);
      expect(await verify(dorothy.public, hash, 9)).to.equal(false);
      // The verify's gas: 64,480 for ML-DSA-65.
      const gas = await context.ethers.estimateGas({
        to: PQ_VERIFIER_ADDRESS,
        data: PQ_VERIFIER.encodeFunctionData('verify', [dorothy.public, hash, ML_DSA_65, signature]),
      });
      expect(gas > 21_000n + 64_800n).to.equal(true, `gas ${gas}`);

      // A contract calling verify: a proxy that STATICCALLs 0x0A01 with its calldata, then
      // returns the result or reverts with it.
      const proxyCode = '0x36600060003760006000366000610a015afa3d600060003e601f573d6000fd5b3d6000f3';
      const init = initCode(proxyCode);
      const createGas = await context.ethers.estimateGas({ from: dorothy.public, data: init });
      const create = await ethTx({ to: null, data: init, gasLimit: createGas + extraGas });
      await sendAndSeal(create);
      const proxy = ethers.getCreateAddress({ from: dorothy.public, nonce: create.nonce });
      expect(await context.ethers.getCode(proxy)).to.equal(proxyCode);
      expect(await verify(dorothy.public, hash, ML_DSA_65, proxy)).to.equal(true);
      expect(await verify(dorothy.public, ethers.keccak256('0x5678'), ML_DSA_65, proxy)).to.equal(false);

      // verifyWithKey: the key is an input, registered by an account or not.
      const verifyWithKey = async (publicKey: Uint8Array, digest: string, scheme: number, sig = signature) => {
        const data = PQ_VERIFIER.encodeFunctionData('verifyWithKey', [publicKey, digest, scheme, sig]);
        const out = await context.ethers.call({ to: PQ_VERIFIER_ADDRESS, data });
        return PQ_VERIFIER.decodeFunctionResult('verifyWithKey', out)[0];
      };
      expect(await verifyWithKey(key.publicKey, hash, ML_DSA_65)).to.equal(true);
      const unregistered = ml_dsa65.keygen(new Uint8Array(32).fill(99));
      const unregisteredSig = ml_dsa65.sign(ethers.getBytes(message), unregistered.secretKey);
      expect(await verifyWithKey(unregistered.publicKey, hash, ML_DSA_65, unregisteredSig)).to.equal(true);
      expect(await verifyWithKey(unregistered.publicKey, hash, ML_DSA_65)).to.equal(false);
      expect(await verifyWithKey(key.publicKey, ethers.keccak256('0x5678'), ML_DSA_65)).to.equal(false);
      expect(await verifyWithKey(key.publicKey, hash, 9)).to.equal(false);
    });

    // One block of alith ECDSA, dorothy PQ, dorothy ECDSA, dorothy PQ, each calling a counter that
    // returns and logs its new value: transaction i returns i + 1 only if every earlier one ran.
    describe('alongside ECDSA transactions, through every transaction RPC', () => {
      const alith = TEST_CONTROLLERS[0];
      // PUSH1 0, SLOAD, PUSH1 1, ADD, DUP1, PUSH1 0, SSTORE, PUSH1 0, MSTORE, then LOG0 and RETURN
      // of that 32-byte word.
      const COUNTER = '0x6000546001018060005560005260206000a060206000f3';
      const rpc = (method: string, params: any[] = []) => customWeb3Request(context.web3, method, params) as Promise<any>;
      const word = (n: number) => ethers.zeroPadValue(ethers.toBeHex(n), 32);
      const lower = (address: string) => address.toLowerCase();
      let counter: string;
      let hashes: string[];
      let senders: string[];
      // The PQ fields of each transaction: none for an ECDSA one.
      let fields: Record<string, string>[];
      let dorothyNonce: number;
      let filters: { pending: string, logs: string, blocks: string };
      let subs: { pending: any, logs: any, heads: any };
      let block: any;
      let receipts: any[];

      before('deploy the counter', async function () {
        this.timeout(60000);
        const raw = await createTransaction(context, { data: initCode(COUNTER), gas: 200_000 });
        const { txResults } = await context.createBlock({ transactions: [raw] });
        let receipt = await rpc('eth_getTransactionReceipt', [txResults[0]]);
        // Under load the pool can take it in after the block is sealed: seal another.
        for (let i = 0; !receipt && i < 5; i++) {
          await context.createBlock();
          receipt = await rpc('eth_getTransactionReceipt', [txResults[0]]);
        }
        counter = lower(receipt.contractAddress);
      });

      after(() => Object.values(subs ?? {}).forEach((sub) => sub.close()));

      it('pending: by hash, eth_pendingTransactions, txpool_*, nonce, pending block, filter, subscription', async function () {
        this.timeout(60000);
        // The pool prunes sealed transactions asynchronously, and txpool_status counts them till then.
        // Under load an earlier test's transaction can also miss its block: seal it here.
        for (let i = 0; i < 100 && (await rpc('txpool_status')).pending !== '0x0'; i++) {
          if (i % 25 === 24) await context.createBlock();
          await sleep(100);
        }
        expect((await rpc('txpool_status')).pending).to.equal('0x0');
        filters = {
          pending: await rpc('eth_newPendingTransactionFilter'),
          logs: await rpc('eth_newFilter', [{ address: counter }]),
          blocks: await rpc('eth_newBlockFilter'),
        };
        subs = {
          pending: await subscribe(context, ['newPendingTransactions']),
          logs: await subscribe(context, ['logs', { address: counter }]),
          heads: await subscribe(context, ['newHeads']),
        };

        dorothyNonce = await ethNonce(context, dorothy.public, 'pending');
        const pq = async (nonce: number) =>
          pqEthTransaction(await ethTx({ nonce, to: counter, gasLimit: 100_000n + extraGas }), signer);
        const ecdsa = (who: { public: string, private: string }, nonce?: number) =>
          createTransaction(context, { from: who.public, privateKey: who.private, to: counter, gas: 100_000, nonce });
        const raws = [
          await ecdsa(alith),
          await pq(dorothyNonce),
          await ecdsa(dorothy, dorothyNonce + 1),
          await pq(dorothyNonce + 2),
        ];
        hashes = [];
        // One by one, so the pool keeps this order.
        for (const raw of raws) hashes.push(await sendRaw(context, raw));
        senders = [alith.public, dorothy.public, dorothy.public, dorothy.public].map(lower);
        fields = raws.map((raw, i) => (i % 2 ? pqFields(raw) : {}));

        for (const [i, hash] of hashes.entries()) {
          const tx = await rpc('eth_getTransactionByHash', [hash]);
          expect([tx.hash, lower(tx.from), tx.blockHash, pqOf(tx)]).to.deep.equal([hash, senders[i], null, fields[i]]);
        }
        const pendingTxs = await rpc('eth_pendingTransactions');
        expect(pendingTxs.map((tx: any) => [tx.hash, lower(tx.from), pqOf(tx)]))
          .to.have.deep.members(hashes.map((hash, i) => [hash, senders[i], fields[i]]));

        expect(await rpc('txpool_status')).to.deep.equal({ pending: '0x4', queued: '0x0' });
        const content = await rpc('txpool_content');
        const pooled = (map: any, who: string) =>
          Object.entries(map).find(([from]) => lower(from) === who)?.[1] as any ?? {};
        // Keyed by nonce, in no particular order.
        const dorothyPooled = Object.entries(pooled(content.pending, lower(dorothy.public)))
          .map(([nonce, tx]: [string, any]) => [Number(nonce), tx.hash, lower(tx.from)])
          .sort((a: any, b: any) => a[0] - b[0]);
        expect(dorothyPooled).to.deep.equal(
          hashes.slice(1).map((hash, i) => [dorothyNonce + i, hash, lower(dorothy.public)]),
        );
        expect((Object.values(pooled(content.pending, lower(alith.public)))[0] as any).hash).to.equal(hashes[0]);
        const inspect = await rpc('txpool_inspect');
        const dorothyInspect = Object.values(pooled(inspect.pending, lower(dorothy.public))) as string[];
        expect(dorothyInspect).to.have.lengthOf(3);
        for (const line of dorothyInspect) expect(lower(line)).to.include(counter);

        expect(await ethNonce(context, dorothy.public, 'pending')).to.equal(dorothyNonce + 3);
        const pendingBlock = await rpc('eth_getBlockByNumber', ['pending', true]);
        expect(pendingBlock.transactions.map((tx: any) => [tx.hash, lower(tx.from), pqOf(tx)]))
          .to.deep.equal(hashes.map((hash, i) => [hash, senders[i], fields[i]]));
        expect(Number(await rpc('eth_getBlockTransactionCountByNumber', ['pending']))).to.equal(4);

        expect(await rpc('eth_getFilterChanges', [filters.pending])).to.have.members(hashes);
        await waitFor(subs.pending, 4);
        expect(subs.pending.results).to.have.members(hashes);
      });

      it('mined: blocks, transactions by index, receipts, logs, filters, subscriptions, fee history', async function () {
        this.timeout(60000);
        await context.createBlock();
        block = await rpc('eth_getBlockByNumber', ['latest', true]);
        // Ethereum clients expect mixHash; zero, as there is no proof of work.
        expect(block.mixHash).to.equal(ethers.ZeroHash);
        expect(block.transactions.map((tx: any) => [tx.hash, lower(tx.from), tx.type, pqOf(tx)]))
          .to.deep.equal(hashes.map((hash, i) => [hash, senders[i], i % 2 ? '0x2' : '0x0', fields[i]]));
        expect(await rpc('eth_getBlockByHash', [block.hash, true])).to.deep.equal(block);
        expect((await rpc('eth_getBlockByNumber', [block.number, false])).transactions).to.deep.equal(hashes);
        expect(await rpc('eth_getBlockTransactionCountByNumber', [block.number])).to.equal('0x4');
        expect(await rpc('eth_getBlockTransactionCountByHash', [block.hash])).to.equal('0x4');
        for (const [i, tx] of block.transactions.entries()) {
          const index = ethers.toQuantity(i);
          expect(await rpc('eth_getTransactionByBlockNumberAndIndex', [block.number, index])).to.deep.equal(tx);
          expect(await rpc('eth_getTransactionByBlockHashAndIndex', [block.hash, index])).to.deep.equal(tx);
          expect(await rpc('eth_getTransactionByHash', [tx.hash])).to.deep.equal(tx);
        }

        receipts = [];
        for (const hash of hashes) receipts.push(await rpc('eth_getTransactionReceipt', [hash]));
        let cumulative = 0n;
        for (const [i, receipt] of receipts.entries()) {
          cumulative += BigInt(receipt.gasUsed);
          expect(receipt).to.include({
            transactionHash: hashes[i], transactionIndex: ethers.toQuantity(i), blockHash: block.hash,
            status: '0x1', to: counter, cumulativeGasUsed: ethers.toQuantity(cumulative),
          });
          expect(lower(receipt.from)).to.equal(senders[i]);
          expect(pqOf(receipt)).to.deep.equal(i % 2 ? { pqType: '0x50', pqScheme: '0x1' } : {});
          expect(receipt.logs.map((log: any) => [log.data, log.logIndex])).to.deep.equal([[word(i + 1), ethers.toQuantity(i)]]);
        }
        // The same call (nonzero → nonzero) costs a PQ transaction exactly the extra gas more.
        expect(BigInt(receipts[1].gasUsed)).to.equal(BigInt(receipts[2].gasUsed) + extraGas);
        expect(BigInt(receipts[3].gasUsed)).to.equal(BigInt(receipts[2].gasUsed) + extraGas);
        expect(BigInt(block.gasUsed)).to.equal(cumulative);
        expect(await rpc('eth_getBlockReceipts', [block.number])).to.deep.equal(receipts);

        const logs = receipts.flatMap((receipt) => receipt.logs);
        expect(await rpc('eth_getLogs', [{ blockHash: block.hash }])).to.deep.equal(logs);
        expect(await rpc('eth_getLogs', [{ fromBlock: block.number, toBlock: block.number, address: counter }]))
          .to.deep.equal(logs);
        expect(await rpc('eth_getFilterChanges', [filters.logs])).to.deep.equal(logs);
        expect(await rpc('eth_getFilterLogs', [filters.logs])).to.deep.equal(logs);
        expect(await rpc('eth_getFilterChanges', [filters.blocks])).to.include(block.hash);
        await waitFor(subs.logs, 4);
        expect(subs.logs.results.map((log: any) => log.transactionHash)).to.deep.equal(hashes);
        await waitFor(subs.heads, 1);
        expect(subs.heads.results.map((head: any) => head.hash)).to.include(block.hash);
        expect(subs.heads.results.map((head: any) => head.mixHash)).to.include(ethers.ZeroHash);

        const history = await rpc('eth_feeHistory', ['0x1', block.number, [50]]);
        expect(history.gasUsedRatio[0]).to.be.closeTo(Number(cumulative) / Number(block.gasLimit), 1e-9);
        expect(history.reward[0]).to.have.lengthOf(1);
        expect(await ethNonce(context, dorothy.public)).to.equal(dorothyNonce + 3);
      });

      it('debug_*: each transaction is traced after replaying the ones before it, PQ or ECDSA', async function () {
        this.timeout(60000);
        const byNumber = await rpc('debug_traceBlockByNumber', [block.number, { tracer: 'callTracer' }]);
        expect(await rpc('debug_traceBlockByHash', [block.hash, { tracer: 'callTracer' }])).to.deep.equal(byNumber);
        expect(byNumber.map((trace: any) => trace.txHash)).to.deep.equal(hashes);
        for (const [i, hash] of hashes.entries()) {
          const call = await rpc('debug_traceTransaction', [hash, { tracer: 'callTracer' }]);
          expect(call).to.deep.equal(byNumber[i].result);
          expect(call).to.include({ from: senders[i], to: counter, output: word(i + 1), gasUsed: receipts[i].gasUsed });
          const steps = await rpc('debug_traceTransaction', [hash]);
          expect(steps.returnValue).to.equal(word(i + 1).slice(2));
          expect(steps.structLogs.map((step: any) => step.op)).to.include.members(['SLOAD', 'SSTORE', 'LOG0', 'RETURN']);
        }
      });

      it('trace_*: trace_transaction, trace_block and trace_filter cover PQ and ECDSA transactions', async function () {
        this.timeout(60000);
        const traces = [];
        for (const [i, hash] of hashes.entries()) {
          const [trace] = await rpc('trace_transaction', [hash]);
          expect(trace).to.deep.include({ transactionHash: hash, transactionPosition: i, blockHash: block.hash });
          expect(trace.action).to.include({ from: senders[i], to: counter });
          expect(trace.result).to.deep.equal({ gasUsed: receipts[i].gasUsed, output: word(i + 1) });
          traces.push(trace);
        }
        expect(await rpc('trace_block', [block.number])).to.deep.equal(traces);
        const range = { fromBlock: block.number, toBlock: block.number };
        expect(await rpc('trace_filter', [{ ...range, toAddress: [counter] }])).to.deep.equal(traces);
        expect(await rpc('trace_filter', [{ ...range, fromAddress: [dorothy.public] }])).to.deep.equal(traces.slice(1));
      });
    });
  });
});

describeDevNode('pallet_pq_account - turning ECDSA off', (context) => {
  const owner = TEST_CONTROLLERS[5];
  const other = TEST_CONTROLLERS[6];
  const key = ml_dsa65.keygen(new Uint8Array(32).fill(21));
  const signer: PqSigner = { address: owner.public, secretKey: key.secretKey, scheme: ML_DSA_65 };

  before('register an ML-DSA Routine key with the ECDSA key', async function () {
    this.timeout(60000);
    await registerRoutineKey(context, owner, signer, key.publicKey);
  });

  it('stops its ECDSA transactions, EIP-7702 authorizations and ecrecover results, not its PQ ones', async function () {
    this.timeout(120000);
    const api = context.polkadotApi;
    const pair = new Keyring({ type: 'ethereum' }).addFromUri(owner.private);
    expect(await ecrecover(context, owner)).to.equal(owner.public);

    // `auth_sig` over "pq-account/auth/v1" ‖ genesis ‖ account ‖ nonce ‖ DisableEcdsa (0x02).
    const auth = pqSign(signer, u8aConcat(
      stringToU8a('pq-account/auth/v1'), api.genesisHash.toU8a(), hexToU8a(owner.public), u32le(0), [2],
    ));
    await api.tx.pqAccount.disableEcdsa('MlDsa65', u8aToHex(auth)).signAndSend(pair);
    await context.createBlock();
    expect(await getExtrinsicResult(context, 'pqAccount', 'disableEcdsa')).to.equal(null);
    expect((await pqAccountOf(context, owner.public)).ecdsaDisabled).to.equal(true);

    expect(await failure(api.tx.system.remark('0x01').signAndSend(pair))).to.include('Invalid signing address');
    expect(await rawRejection(context, await ecdsaTransfer(context, owner))).to.include('invalid sender');
    expect(await ecrecover(context, owner)).to.equal(null);

    const chainId = (await context.ethers.getNetwork()).chainId;
    const gasPrice = BigInt(await context.web3.eth.getGasPrice());
    const authorization = await new ethers.Wallet(owner.private).authorize({
      address: other.public, nonce: await ethNonce(context, owner.public), chainId,
    });
    const delegation = await new ethers.Wallet(other.private).signTransaction({
      type: 4, chainId, nonce: await ethNonce(context, other.public), maxFeePerGas: gasPrice,
      maxPriorityFeePerGas: 0n, gasLimit: 100_000n, to: other.public, authorizationList: [authorization],
    });
    expect(await rawRejection(context, delegation)).to.include('invalid sender');

    // Its PQ key still signs.
    const tx: EthTx = {
      chainId, nonce: await ethNonce(context, owner.public), maxPriorityFeePerGas: 0n, maxFeePerGas: gasPrice,
      gasLimit: 21_000n + await txExtraGas(context, ML_DSA_65), to: other.public, value: 1n, data: '0x',
    };
    const hash = await sendRaw(context, pqEthTransaction(tx, signer));
    await context.createBlock();
    expect((await context.ethers.getTransactionReceipt(hash))!.status).to.equal(1);
  });
});

describeDevNode('pallet_pq_account - the ECDSA freeze', (context) => {
  // Sudo, Council and Technical Committee: Alith, Baltathar and Charleth.
  const guardians = TEST_CONTROLLERS.slice(0, 3);
  const keys = guardians.map((_, i) => ml_dsa65.keygen(new Uint8Array(32).fill(31 + i)));
  const legacy = TEST_CONTROLLERS[4];

  async function freeze(at: number): Promise<string | null> {
    const alith = new Keyring({ type: 'ethereum' }).addFromUri(guardians[0].private);
    const api = context.polkadotApi;
    await api.tx.sudo.sudo(api.tx.pqAccount.freezeEcdsa(at)).signAndSend(alith);
    await context.createBlock();
    return getExtrinsicResult(context, 'sudo', 'sudo');
  }

  async function blockNumber(): Promise<number> {
    return (await context.polkadotApi.rpc.chain.getHeader()).number.toNumber();
  }

  it('refuses a registration by the code an account delegated to', async function () {
    this.timeout(60000);
    // CALLs 0x0A00 with its calldata, and reverts if that does.
    const forwarder = '0x363d3d373d3d363d3d610a005af13d600060003e601b573d6000fd5b3d6000f3';
    const owner = ethers.Wallet.createRandom();
    const funder = new ethers.Wallet(TEST_CONTROLLERS[5].private);
    const { chainId } = await context.ethers.getNetwork();
    const fees = { chainId, type: 2, maxFeePerGas: BigInt(await context.web3.eth.getGasPrice()), maxPriorityFeePerGas: 0n };
    const nonce = await ethNonce(context, funder.address);
    const deploy = await sendRaw(context, await funder.signTransaction({ ...fees, nonce, gasLimit: 1_000_000n, data: initCode(forwarder) }));
    await sendRaw(context, await funder.signTransaction({
      ...fees, nonce: nonce + 1, gasLimit: 21_000n, to: owner.address, value: 10n ** 19n,
    }));
    const { contractAddress } = await seal(context, deploy);

    const key = ml_dsa65.keygen(new Uint8Array(32).fill(41));
    const signer: PqSigner = { address: owner.address, secretKey: key.secretKey, scheme: ML_DSA_65 };
    const pop = pqSign(signer, u8aConcat(
      stringToU8a('pq-account/pop/v1'), context.polkadotApi.genesisHash.toU8a(), hexToU8a(owner.address),
    ));
    const data = new ethers.Interface(['function registerKeys((uint8,uint8,bytes,bytes)[])'])
      .encodeFunctionData('registerKeys', [[[ML_DSA_65, 0, key.publicKey, pop]]]);
    const call = { ...fees, data, gasLimit: 2_000_000n };
    const authorization = await owner.authorize({ address: contractAddress!, nonce: 1, chainId });
    const viaDelegate = await seal(context, await sendRaw(context, await owner.signTransaction({
      ...call, type: 4, nonce: 0, to: owner.address, authorizationList: [authorization],
    })));
    expect(viaDelegate.status).to.equal(0);
    expect(await pqAccountOf(context, owner.address)).to.equal(null);

    // Undelegated, it registers the key itself.
    const undelegate = await owner.authorize({ address: ethers.ZeroAddress, nonce: 3, chainId });
    const direct = await seal(context, await sendRaw(context, await owner.signTransaction({
      ...call, type: 4, nonce: 2, to: '0x0000000000000000000000000000000000000A00', authorizationList: [undelegate],
    })));
    expect(direct.status).to.equal(1);
    expect((await pqAccountOf(context, owner.address)).ecdsaDisabled).to.equal(false);
  });

  it('is refused until every guardian holds PQ keys, then blocks every ECDSA signature', async function () {
    this.timeout(180000);
    const api = context.polkadotApi;
    expect(await freeze(await blockNumber() + 10)).to.equal('GuardianWithoutPqKeys');

    for (const [i, guardian] of guardians.entries()) {
      const signer: PqSigner = { address: guardian.public, secretKey: keys[i].secretKey, scheme: ML_DSA_65 };
      await registerRoutineKey(context, guardian, signer, keys[i].publicKey);
    }
    // A scheduled freeze can be cancelled, or moved.
    expect(await freeze(await blockNumber() + 5)).to.equal(null);
    await api.tx.sudo.sudo(api.tx.pqAccount.cancelEcdsaFreeze())
      .signAndSend(new Keyring({ type: 'ethereum' }).addFromUri(guardians[0].private));
    await context.createBlock();
    expect((await api.query.pqAccount.ecdsaFreezeAt() as any).isNone).to.equal(true);
    expect(await freeze(await blockNumber() + 50)).to.equal(null);
    const at = await blockNumber() + 3;
    expect(await freeze(at)).to.equal(null);
    expect((await api.query.pqAccount.ecdsaFreezeAt() as any).toJSON()).to.equal(at);
    expect(await ecrecover(context, legacy)).to.equal(legacy.public);

    while (await blockNumber() < at) await context.createBlock();
    const alith = new Keyring({ type: 'ethereum' }).addFromUri(guardians[0].private);
    expect(await failure(api.tx.system.remark('0x01').signAndSend(alith))).to.include('Invalid signing address');
    expect(await rawRejection(context, await ecdsaTransfer(context, legacy))).to.include('invalid sender');
    expect(await ecrecover(context, legacy)).to.equal(null);

    // The sudo key still governs, with its PQ key.
    const alithSigner: PqSigner = { address: guardians[0].public, secretKey: keys[0].secretKey, scheme: ML_DSA_65 };
    const call = api.tx.sudo.sudo(api.tx.system.remark('0x01')).method.toU8a();
    const events = await include(context, pqTransaction(context, alithSigner, call, await nonceOf(context, guardians[0].public)));
    expect(events.map((e) => e.name)).to.include('sudo.Sudid');
    expect(events.find((e) => e.name === 'sudo.Sudid')!.data[0]).to.deep.equal({ ok: null });
  });
});
