use crate::{self as pallet_bfc_offences, Event};

use bp_staking::traits::OffenceHandler;
use frame_support::{
	construct_runtime, derive_impl,
	traits::{ConstBool, ConstU32, ReservableCurrency},
};
use sp_runtime::{BuildStorage, Perbill};

construct_runtime!(
	pub enum Test {
		System: frame_system,
		Balances: pallet_balances,
		BfcOffences: pallet_bfc_offences,
	}
);

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type Block = frame_system::mocking::MockBlock<Test>;
	type AccountData = pallet_balances::AccountData<u64>;
}

#[derive_impl(pallet_balances::config_preludes::TestDefaultConfig)]
impl pallet_balances::Config for Test {
	type AccountStore = System;
}

impl pallet_bfc_offences::Config for Test {
	type Currency = Balances;
	type Slash = ();
	type DefaultOffenceExpirationInSessions = ConstU32<24>;
	type DefaultFullMaximumOffenceCount = ConstU32<5>;
	type DefaultBasicMaximumOffenceCount = ConstU32<3>;
	type IsOffenceActive = ConstBool<true>;
	type IsSlashActive = ConstBool<true>;
	type WeightInfo = ();
}

const CONTROLLER: u64 = 1;
const STASH: u64 = 2;

fn new_test_ext() -> sp_io::TestExternalities {
	let mut storage = frame_system::GenesisConfig::<Test>::default().build_storage().unwrap();
	pallet_balances::GenesisConfig::<Test> { balances: vec![(STASH, 1_000)], ..Default::default() }
		.assimilate_storage(&mut storage)
		.unwrap();
	pallet_bfc_offences::GenesisConfig::<Test>::default()
		.assimilate_storage(&mut storage)
		.unwrap();
	let mut ext = sp_io::TestExternalities::new(storage);
	ext.execute_with(|| System::set_block_number(1));
	ext
}

fn slashed_events() -> Vec<u64> {
	System::events()
		.into_iter()
		.filter_map(|r| match r.event {
			RuntimeEvent::BfcOffences(Event::Slashed { amount, .. }) => Some(amount),
			_ => None,
		})
		.collect()
}

#[test]
fn slash_reports_the_full_amount_when_the_reserve_covers_it() {
	new_test_ext().execute_with(|| {
		Balances::reserve(&STASH, 400).unwrap();

		let slashed = BfcOffences::try_slash(&CONTROLLER, &STASH, Perbill::from_percent(50), 400);

		assert_eq!(slashed, 200);
		assert_eq!(Balances::reserved_balance(STASH), 200);
		assert_eq!(slashed_events(), vec![200]);
	});
}

#[test]
fn slash_reports_only_what_the_reserve_covers() {
	new_test_ext().execute_with(|| {
		// The bond says 400, but only 100 is reserved.
		Balances::reserve(&STASH, 100).unwrap();

		let slashed = BfcOffences::try_slash(&CONTROLLER, &STASH, Perbill::from_percent(50), 400);

		assert_eq!(slashed, 100);
		assert_eq!(Balances::reserved_balance(STASH), 0);
		assert_eq!(Balances::total_issuance(), 900);
		assert_eq!(slashed_events(), vec![100]);
	});
}
