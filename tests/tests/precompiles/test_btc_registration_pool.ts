import { expect } from 'chai';

import { Keyring } from '@polkadot/api';

import { TEST_CONTROLLERS } from '../../constants/keys';
import { describeDevNode } from '../set_dev_node';

const PRECOMPILE_ADDRESS = '0x0000000000000000000000000000000000000100';

describeDevNode('precompile_btc_registration_pool - map view gas', (context) => {
  // Regression: views iterating a map any signed account can grow must charge per entry, otherwise a
  // contract can loop STATICCALLs over a large map and stall block production.
  it('should charge per entry when iterating `RegistrationPool`', async function () {
    const keyring = new Keyring({ type: 'ethereum' });
    const users = TEST_CONTROLLERS.slice(1, 5).map((k) => keyring.addFromUri(k.private));
    const views = ['registrationPool(uint32)', 'pendingRegistrations(uint32)', 'vaultAddresses(uint32)'];
    const estimate = async (sig: string) => Number(await context.web3.eth.estimateGas({
      from: TEST_CONTROLLERS[0].public,
      to: PRECOMPILE_ADDRESS,
      data: context.web3.eth.abi.encodeFunctionSignature(sig) + context.web3.eth.abi.encodeParameter('uint32', 0).slice(2),
    }));

    const before = await Promise.all(views.map(estimate));

    for (const user of users) {
      await context.polkadotApi.tx.btcRegistrationPool.requestVault('bcrt1qurj4xpaw95jlr28lqhankfdqce7tatgkeqrk9q').signAndSend(user);
    }
    await context.createBlock();

    const round: any = await context.polkadotApi.query.btcRegistrationPool.currentRound();
    const registered = await context.polkadotApi.query.btcRegistrationPool.registrationPool.keys(round);
    expect(registered.length).eq(users.length);

    const after = await Promise.all(views.map(estimate));
    views.forEach((view, i) => expect(after[i] - before[i], view).greaterThanOrEqual(users.length * 4000));
  });
});
