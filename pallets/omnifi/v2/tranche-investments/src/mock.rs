//! Mock runtime for `pallet-tranche-investments-v2` unit tests.
//!
//! `T::Vaults` / `T::Adapters` accept every vault and adapter, like
//! `pallet-tranche-permissions`' mock: the checks against pallet-tranche-system are
//! exercised by the benchmarks against the dev runtime, not here.

use crate as pallet_tranche_investments_v2;

use frame_support::{
	construct_runtime, parameter_types,
	traits::{ConstU64, Everything},
};
use pallet_tranche_system::{AdapterInspect, AdapterKey, ProductId, VaultId, VaultInspect};
use sp_core::H256;
use sp_runtime::{
	traits::{BlakeTwo256, IdentityLookup},
	BuildStorage,
};

type Block = frame_system::mocking::MockBlock<Test>;

construct_runtime!(
	pub enum Test {
		System: frame_system,
		Timestamp: pallet_timestamp,
		Investments: pallet_tranche_investments_v2,
	}
);

parameter_types! {
	pub const BlockHashCount: u64 = 256;
	pub const SS58Prefix: u8 = 42;
}

impl frame_system::Config for Test {
	type BaseCallFilter = Everything;
	type DbWeight = ();
	type RuntimeOrigin = RuntimeOrigin;
	type RuntimeTask = RuntimeTask;
	type Nonce = u64;
	type Block = Block;
	type RuntimeCall = RuntimeCall;
	type Hash = H256;
	type Hashing = BlakeTwo256;
	type AccountId = u64;
	type Lookup = IdentityLookup<Self::AccountId>;
	type RuntimeEvent = RuntimeEvent;
	type BlockHashCount = BlockHashCount;
	type Version = ();
	type PalletInfo = PalletInfo;
	type AccountData = ();
	type OnNewAccount = ();
	type OnKilledAccount = ();
	type SystemWeightInfo = ();
	type BlockWeights = ();
	type BlockLength = ();
	type SS58Prefix = SS58Prefix;
	type OnSetCode = ();
	type MaxConsumers = frame_support::traits::ConstU32<16>;
	type SingleBlockMigrations = ();
	type MultiBlockMigrator = ();
	type PreInherents = ();
	type PostInherents = ();
	type PostTransactions = ();
	type ExtensionsWeightInfo = ();
}

impl pallet_timestamp::Config for Test {
	type Moment = u64;
	type OnTimestampSet = ();
	type MinimumPeriod = ConstU64<1>;
	type WeightInfo = ();
}

pub struct MockVaults;
impl VaultInspect for MockVaults {
	fn vault_belongs_to_product(_: ProductId, _: &VaultId) -> bool {
		true
	}
	fn vault_chains_belong_to_product(_: ProductId, _: &[u64]) -> bool {
		true
	}
	fn product_id_for_vault(_: &VaultId) -> Option<ProductId> {
		Some(0)
	}
}

pub struct MockAdapters;
impl AdapterInspect for MockAdapters {
	fn multichain_adapter_belongs_to_product(_: ProductId, _: &AdapterKey) -> bool {
		true
	}
	fn adapter_belongs_to_product(_: ProductId, _: &AdapterKey) -> bool {
		true
	}
	fn adapter_chains_belong_to_product(_: ProductId, _: &[u64]) -> bool {
		true
	}
}

impl pallet_tranche_investments_v2::Config for Test {
	type ValuationOrigin = pallet_tranche_investments_v2::EnsureValuation<Test>;
	type Vaults = MockVaults;
	type Adapters = MockAdapters;
	type WeightInfo = ();
	#[cfg(feature = "runtime-benchmarks")]
	type BenchmarkHelper = ();
}

pub fn new_test_ext() -> sp_io::TestExternalities {
	let mut ext: sp_io::TestExternalities =
		frame_system::GenesisConfig::<Test>::default().build_storage().unwrap().into();
	ext.execute_with(|| System::set_block_number(1));
	ext
}
