use crate as pallet_pq_account;

pub use fp_account::AccountId20;
use frame_support::{
	construct_runtime, derive_impl, parameter_types,
	traits::{
		fungible::{Balanced, Credit},
		ConstU64, OnUnbalanced,
	},
	weights::Weight,
};
use frame_system::EnsureRoot;
use pallet_evm::{FeeCalculator, IdentityAddressMapping};
use sp_core::U256;
use sp_runtime::BuildStorage;

pub type AccountId = AccountId20;
pub type Balance = u64;

pub const ALICE: AccountId = AccountId20([1; 20]);
pub const BOB: AccountId = AccountId20([2; 20]);
/// Receives the storage charge.
pub const TREASURY: AccountId = AccountId20([99; 20]);
pub const FEE_PER_BYTE: Balance = 10;
/// EVM gas price, kept at 1 so gas fees fit the test balances.
pub const GAS_PRICE: u64 = 1;
pub const CHAIN_ID: u64 = 49_088;

construct_runtime!(
	pub enum Test {
		System: frame_system,
		Balances: pallet_balances,
		Timestamp: pallet_timestamp,
		EVM: pallet_evm,
		Ethereum: pallet_ethereum,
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

impl pallet_timestamp::Config for Test {
	type Moment = u64;
	type OnTimestampSet = ();
	type MinimumPeriod = ConstU64<1>;
	type WeightInfo = ();
}

pub struct GasPrice;
impl FeeCalculator for GasPrice {
	fn min_gas_price() -> (U256, Weight) {
		(GAS_PRICE.into(), Weight::zero())
	}
}

parameter_types! {
	/// The runtime's: 1 s of weight per 160 M gas.
	pub WeightPerGas: Weight = Weight::from_parts(6_250, 0);
	pub GasLimit: U256 = U256::from(10_000_000);
	pub const ChainId: u64 = CHAIN_ID;
}

impl pallet_evm::Config for Test {
	type AccountProvider = pallet_evm::FrameSystemAccountProvider<Self>;
	type FeeCalculator = GasPrice;
	type GasWeightMapping = pallet_evm::FixedGasWeightMapping<Self>;
	type WeightPerGas = WeightPerGas;
	type BlockHashMapping = pallet_evm::SubstrateBlockHashMapping<Self>;
	type CallOrigin = pallet_evm::EnsureAddressRoot<AccountId>;
	type WithdrawOrigin = pallet_evm::EnsureAddressNever<AccountId>;
	type AddressMapping = IdentityAddressMapping;
	type Currency = Balances;
	type PrecompilesType = ();
	type PrecompilesValue = ();
	type ChainId = ChainId;
	type BlockGasLimit = GasLimit;
	type TransactionGasLimit = GasLimit;
	type Runner = pallet_evm::runner::stack::Runner<Self>;
	type OnChargeTransaction = ();
	type OnCreate = ();
	type FindAuthor = ();
	type GasLimitPovSizeRatio = ();
	// The runtime's value, so `init_extra_gas` charges real storage gas.
	type GasLimitStorageGrowthRatio = ConstU64<146>;
	type CreateOriginFilter = ();
	type CreateInnerOriginFilter = ();
	type FeelessCallFilter = ();
	type Timestamp = Timestamp;
	type WeightInfo = ();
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

#[derive_impl(pallet_ethereum::config_preludes::TestDefaultConfig)]
impl pallet_ethereum::Config for Test {}

impl pallet_pq_account::Config for Test {
	type Currency = Balances;
	type OnStorageCharge = FeeHandler;
	type StorageFeePerByte = ConstU64<FEE_PER_BYTE>;
	type GovernanceOrigin = EnsureRoot<AccountId>;
	type EthereumOrigin = pallet_ethereum::EnsureEthereumTransaction;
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
