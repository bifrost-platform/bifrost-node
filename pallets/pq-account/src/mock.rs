use crate as pallet_pq_account;
use crate::PqScheme;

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

/// A real PQ key pair for tests.
pub enum TestKey {
	Ml(ml_dsa::SigningKey<ml_dsa::MlDsa65>),
	Slh(slh_dsa::SigningKey<slh_dsa::Sha2_192s>),
}

impl TestKey {
	pub fn ml(seed: u8) -> Self {
		TestKey::Ml(ml_dsa::SigningKey::<ml_dsa::MlDsa65>::from_seed(&[seed; 32].into()))
	}

	pub fn slh(seed: u8) -> Self {
		TestKey::Slh(slh_dsa::SigningKey::<slh_dsa::Sha2_192s>::slh_keygen_internal(
			&[seed; 24],
			&[seed ^ 0x5a; 24],
			&[seed ^ 0xa5; 24],
		))
	}

	pub fn scheme(&self) -> PqScheme {
		match self {
			TestKey::Ml(_) => PqScheme::MlDsa65,
			TestKey::Slh(_) => PqScheme::SlhDsaSha2_192s,
		}
	}

	pub fn public(&self) -> Vec<u8> {
		match self {
			TestKey::Ml(sk) => sk.expanded_key().verifying_key().encode().to_vec(),
			TestKey::Slh(sk) => {
				let vk: &slh_dsa::VerifyingKey<slh_dsa::Sha2_192s> = sk.as_ref();
				vk.to_bytes().to_vec()
			},
		}
	}

	pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
		match self {
			TestKey::Ml(sk) =>
				sk.expanded_key().sign_deterministic(msg, &[]).unwrap().encode().to_vec(),
			TestKey::Slh(sk) =>
				sk.try_sign_with_context(msg, &[], None).unwrap().to_bytes().to_vec(),
		}
	}
}
