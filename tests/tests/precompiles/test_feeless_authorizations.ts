import { expect } from 'chai';
import { ethers } from 'ethers';

import { Keyring } from '@polkadot/api';

import { TEST_CONTROLLERS } from '../../constants/keys';

import { customWeb3Request } from '../providers';
import { describeDevNode } from '../set_dev_node';

const [alith, baltathar] = TEST_CONTROLLERS;

// BifrostTransactionPayment precompile; `clearUserFeeToken()` on it is feeless for an account that
// has a fee token.
const TX_PAYMENT_PRECOMPILE = '0x0000000000000000000000000000000000000810';
const CLEAR_USER_FEE_TOKEN = '0xc1e1da08';
const GAS_PRICE = 1_000_000_000_000n;

describeDevNode('Feeless calls carrying EIP-7702 authorizations', (context) => {
  let chainId: bigint;

  before('record chain id', async () => {
    chainId = await context.web3.eth.getChainId();
  });

  // An authorization from a fresh account, delegating to an arbitrary address.
  async function freshAuthorization() {
    const authority = ethers.Wallet.createRandom();
    const auth = await authority.authorizeSync({
      address: ethers.Wallet.createRandom().address,
      chainId,
      nonce: 0,
    });
    return { authority: authority.address, auth };
  }

  // Sets a fee token the chain does not accept: the account can no longer pay with it.
  async function setFeeToken(address: string) {
    const api = context.polkadotApi;
    const key = api.query.bifrostTransactionPayment.userFeeToken.key(address);
    const token = ethers.Wallet.createRandom().address;
    await api.tx.sudo.sudo(api.tx.system.setStorage([[key, token]]))
      .signAndSend(new Keyring({ type: 'ethereum' }).addFromUri(alith.private));
    await context.createBlock();
    expect((await api.query.bifrostTransactionPayment.userFeeToken(address)).toString().toLowerCase())
      .to.equal(token.toLowerCase());
  }

  async function send(rawTx: string) {
    const { txResults } = await context.createBlock({ transactions: [rawTx] });
    return txResults[0];
  }

  it('lets an account without balance make a feeless call', async () => {
    const sender = ethers.Wallet.createRandom();
    await setFeeToken(sender.address);
    const rawTx = await sender.signTransaction({
      type: 2,
      chainId,
      nonce: 0,
      to: TX_PAYMENT_PRECOMPILE,
      data: CLEAR_USER_FEE_TOKEN,
      gasLimit: 100_000n,
      maxFeePerGas: GAS_PRICE,
      maxPriorityFeePerGas: 0n,
      value: 0n,
    });

    const txHash = await send(rawTx);
    expect(txHash, JSON.stringify(txHash)).to.match(/^0x/);
    const receipt = await context.web3.eth.getTransactionReceipt(txHash as string);
    expect(receipt.status).to.equal(1n);
    expect(await context.web3.eth.getBalance(sender.address)).to.equal(0n);
  });

  it('refuses a feeless call with authorizations from an account without balance', async () => {
    const sender = ethers.Wallet.createRandom();
    await setFeeToken(sender.address);
    const { authority, auth } = await freshAuthorization();
    const rawTx = await sender.signTransaction({
      type: 4,
      chainId,
      nonce: 0,
      to: TX_PAYMENT_PRECOMPILE,
      data: CLEAR_USER_FEE_TOKEN,
      gasLimit: 100_000n,
      maxFeePerGas: GAS_PRICE,
      maxPriorityFeePerGas: 0n,
      value: 0n,
      authorizationList: [auth],
    });

    let error: any;
    try {
      await customWeb3Request(context.web3, 'eth_sendRawTransaction', [rawTx]);
    } catch (err: any) {
      error = err;
    }
    expect(error, 'the pool should reject the transaction').to.exist;
    expect(String(error.message ?? error)).to.match(/insufficient funds/);
    await context.createBlock();
    expect(await context.web3.eth.getCode(authority)).to.equal('0x');
  });

  it('charges the fee of a feeless call with authorizations', async () => {
    const sender = new ethers.Wallet(baltathar.private);
    await setFeeToken(baltathar.public);
    const { authority, auth } = await freshAuthorization();
    const balanceBefore = await context.web3.eth.getBalance(baltathar.public);
    const rawTx = await sender.signTransaction({
      type: 4,
      chainId,
      nonce: Number(await context.web3.eth.getTransactionCount(baltathar.public, 'pending')),
      to: TX_PAYMENT_PRECOMPILE,
      data: CLEAR_USER_FEE_TOKEN,
      gasLimit: 100_000n,
      maxFeePerGas: GAS_PRICE,
      maxPriorityFeePerGas: 0n,
      value: 0n,
      authorizationList: [auth],
    });

    const txHash = await send(rawTx);
    expect(txHash, JSON.stringify(txHash)).to.match(/^0x/);
    const receipt = await context.web3.eth.getTransactionReceipt(txHash as string);
    expect(receipt.status).to.equal(1n);
    expect(await context.web3.eth.getCode(authority)).to.not.equal('0x');
    const fee = receipt.gasUsed * receipt.effectiveGasPrice;
    expect(fee > 0n, 'fee should be charged').to.be.true;
    expect(await context.web3.eth.getBalance(baltathar.public)).to.equal(balanceBefore - fee);
  });
});
