import { Keyring } from '@polkadot/api';
import { expect } from 'chai';
import { ethers } from 'ethers';

import { ERC20_ABI, ERC20_BYTE_CODE } from '../../constants/ERC20';
import { TEST_CONTROLLERS } from '../../constants/keys';
import { customWeb3Request } from '../providers';
import { describeDevNode } from '../set_dev_node';

const GAS_PRICE = 1_000_000_000_000n;
const BIFROST_CHAIN_ID = 49088;
// Oracle manager stub: every `last_oracle_info(bytes32)` call returns (1, (1e18, 0, 0, 0, 0)), a price of 1.
const MOCK_ORACLE_MANAGER = '0x601680600b6000396000f3' + '6001600052670de0b6b3a764000060205260c06000f3';

describeDevNode('pallet_bifrost_evm_tx_payment - ERC20 fees', (context) => {
  const keyring = new Keyring({ type: 'ethereum' });
  const alith = keyring.addFromUri(TEST_CONTROLLERS[0].private);
  const baltathar = keyring.addFromUri(TEST_CONTROLLERS[1].private);
  const alithWallet = new ethers.Wallet(TEST_CONTROLLERS[0].private);
  const baltatharWallet = new ethers.Wallet(TEST_CONTROLLERS[1].private);

  let chainId: bigint;
  let token: string;
  const nonce = async (address: string) => Number(await context.web3.eth.getTransactionCount(address, 'pending'));
  const sign = (wallet: ethers.Wallet, tx: ethers.TransactionRequest) =>
    wallet.signTransaction({ chainId, gasPrice: GAS_PRICE, value: 0n, ...tx });

  before('deploy a token and its oracle, and make it the fee token of alith and baltathar', async function () {
    this.timeout(60000);
    const api = context.polkadotApi;
    chainId = await context.web3.eth.getChainId();

    const n = await nonce(alithWallet.address);
    const oracleManager = ethers.getCreateAddress({ from: alithWallet.address, nonce: n });
    token = ethers.getCreateAddress({ from: alithWallet.address, nonce: n + 1 });
    await context.createBlock({
      transactions: [
        await sign(alithWallet, { nonce: n, data: MOCK_ORACLE_MANAGER, gasLimit: 200_000n }),
        await sign(alithWallet, { nonce: n + 1, data: '0x' + ERC20_BYTE_CODE, gasLimit: 3_000_000n }),
        await sign(alithWallet, {
          nonce: n + 2,
          to: token,
          gasLimit: 100_000n,
          data: new ethers.Interface(ERC20_ABI).encodeFunctionData('transfer', [baltatharWallet.address, 10n ** 19n]),
        }),
      ],
    });

    const oracleId = (id: number) => '0x' + id.toString(16).padStart(64, '0');
    await api.tx.sudo.sudo(api.tx.utility.batchAll([
      api.tx.oracleRegistry.setOracleManagerContract(oracleManager),
      api.tx.oracleRegistry.setNativeCurrencyOracle(BIFROST_CHAIN_ID, oracleId(1)),
      api.tx.oracleRegistry.setAssetOracle(token, oracleId(2)),
      api.tx.bifrostTransactionPayment.addFeeToken(token, {
        enabled: true,
        decimals: 18,
        maxStalenessSeconds: 0,
        minBalance: 0,
      }),
    ])).signAndSend(alith);
    await context.createBlock();
    await api.tx.bifrostTransactionPayment.setUserFeeToken(token).signAndSend(alith);
    await api.tx.bifrostTransactionPayment.setUserFeeToken(token).signAndSend(baltathar);
    await context.createBlock();
  });

  it('shows each ERC20 fee in the receipt of its own transaction', async function () {
    const collector = context.polkadotApi.consts.bifrostTransactionPayment.feeCollectorAddress.toString();
    const collectorNonce = await nonce(collector);
    const alithNonce = await nonce(alithWallet.address);
    const baltatharNonce = await nonce(baltatharWallet.address);
    const to = ethers.Wallet.createRandom().address;

    // two ERC20-fee transactions in one block, each refunded the gas it does not use
    const { txResults } = await context.createBlock({
      transactions: [
        await sign(alithWallet, { nonce: alithNonce, to, value: 1n, gasLimit: 30_000n }),
        await sign(baltatharWallet, { nonce: baltatharNonce, to, value: 1n, gasLimit: 30_000n }),
      ],
    });

    const receipts: any[] = await Promise.all(
      txResults.map((hash) => customWeb3Request(context.web3, 'eth_getTransactionReceipt', [hash])),
    );
    expect(receipts.map((r) => r.blockHash)).to.deep.equal([receipts[0].blockHash, receipts[0].blockHash]);
    expect(receipts.map((r) => r.from)).to.deep.equal([
      alithWallet.address.toLowerCase(),
      baltatharWallet.address.toLowerCase(),
    ]);
    // same gas price, so the pool may put either one first
    expect(receipts.map((r) => r.transactionIndex).sort()).to.deep.equal(['0x0', '0x1']);
    for (const receipt of receipts) {
      expect(receipt.alternativeFeePayment?.token, `fee of ${receipt.from}`).to.equal(token.toLowerCase());
    }

    // the token transfers that move the fee are internal calls: no nonce of their own
    expect(await nonce(alithWallet.address)).to.equal(alithNonce + 1);
    expect(await nonce(baltatharWallet.address)).to.equal(baltatharNonce + 1);
    expect(await nonce(collector)).to.equal(collectorNonce);
  });

  it('traces only the transaction itself, not the calls that move its ERC20 fee', async function () {
    const from = alithWallet.address.toLowerCase();
    const to = ethers.Wallet.createRandom().address.toLowerCase();
    const { txResults } = await context.createBlock({
      transactions: [await sign(alithWallet, { nonce: await nonce(from), to, value: 1n, gasLimit: 30_000n })],
    });
    const [hash] = txResults;
    const receipt: any = await customWeb3Request(context.web3, 'eth_getTransactionReceipt', [hash]);
    expect(receipt.alternativeFeePayment?.token).to.equal(token.toLowerCase());

    const call: any = await customWeb3Request(context.web3, 'debug_traceTransaction', [hash, { tracer: 'callTracer' }]);
    expect([call.from, call.to?.toLowerCase(), BigInt(call.value)]).to.deep.equal([from, to, 1n]);
    expect(call.calls ?? []).to.be.empty;

    // `to` has no code, so every opcode step would come from the fee calls
    const steps: any = await customWeb3Request(context.web3, 'debug_traceTransaction', [hash]);
    expect(steps.structLogs).to.be.empty;

    const traces: any[] = await customWeb3Request(context.web3, 'trace_transaction', [hash]);
    expect(traces.map((t) => [t.action.from, t.action.to?.toLowerCase(), BigInt(t.action.value)])).to.deep.equal([
      [from, to, 1n],
    ]);
  });
});
