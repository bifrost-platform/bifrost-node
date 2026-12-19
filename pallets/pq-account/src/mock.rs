use crate as pallet_pq_account;

use frame_support::{
	construct_runtime, derive_impl,
	traits::{
		fungible::{Balanced, Credit},
		ConstU64, OnUnbalanced,
	},
};
use frame_system::EnsureRoot;
use sp_runtime::BuildStorage;

pub type AccountId = u64;
pub type Balance = u64;

pub const ALICE: AccountId = 1;
pub const BOB: AccountId = 2;
/// Receives the storage charge.
pub const TREASURY: AccountId = 99;
pub const FEE_PER_BYTE: Balance = 10;

construct_runtime!(
	pub enum Test {
		System: frame_system,
		Balances: pallet_balances,
		PqAccount: pallet_pq_account,
	}
);

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type Block = frame_system::mocking::MockBlock<Test>;
	type AccountId = AccountId;
	type Lookup = sp_runtime::traits::IdentityLookup<AccountId>;
	type AccountData = pallet_balances::AccountData<Balance>;
}

#[derive_impl(pallet_balances::config_preludes::TestDefaultConfig)]
impl pallet_balances::Config for Test {
	type Balance = Balance;
	type AccountStore = System;
}

/// Like the runtime's `DealWithFees`: implements only `on_unbalanceds` (fees, then tips), so a
/// charge handed over through `on_unbalanced` would be dropped.
pub struct FeeHandler;
impl OnUnbalanced<Credit<AccountId, Balances>> for FeeHandler {
	fn on_unbalanceds(mut fees_then_tips: impl Iterator<Item = Credit<AccountId, Balances>>) {
		if let Some(fees) = fees_then_tips.next() {
			let _ = Balances::resolve(&TREASURY, fees);
		}
	}
}

impl pallet_pq_account::Config for Test {
	type Currency = Balances;
	type OnStorageCharge = FeeHandler;
	type StorageFeePerByte = ConstU64<FEE_PER_BYTE>;
	type GovernanceOrigin = EnsureRoot<AccountId>;
	type WeightInfo = ();
}

pub fn new_test_ext() -> sp_io::TestExternalities {
	let mut t = frame_system::GenesisConfig::<Test>::default().build_storage().unwrap();
	pallet_balances::GenesisConfig::<Test> {
		balances: vec![(ALICE, 1_000_000), (BOB, 1_000_000), (TREASURY, 1)],
		..Default::default()
	}
	.assimilate_storage(&mut t)
	.unwrap();
	let mut ext = sp_io::TestExternalities::new(t);
	ext.execute_with(|| System::set_block_number(1));
	ext
}

pub use crate::testing::TestKey;
