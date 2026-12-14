//! Runtime-level storage migrations shared by the Bifrost runtimes.

use frame_support::{
	traits::{Get, GetStorageVersion, OnRuntimeUpgrade, PalletInfoAccess, StorageVersion},
	weights::Weight,
};
use sp_core::H160;
use sp_std::{marker::PhantomData, vec::Vec};

/// Drops every in-flight motion of a `pallet_collective` instance and records storage version 5
/// (stable2611 hashes proposals as `hash((call, threshold))`).
///
/// Used instead of upstream `pallet_collective::migrations::v5::MigrateToV5`, which only runs
/// from on-chain version 4: some live instances never had their version recorded (on-chain 0).
/// A no-op once the instance is at version 5.
pub struct ClearMotionsToV5<T, I>(PhantomData<(T, I)>);

impl<T: pallet_collective::Config<I>, I: 'static> OnRuntimeUpgrade for ClearMotionsToV5<T, I> {
	fn on_runtime_upgrade() -> Weight {
		let db = T::DbWeight::get();
		if pallet_collective::Pallet::<T, I>::on_chain_storage_version() >= 5 {
			return db.reads(1);
		}
		// `Consideration = ()` in our runtimes, so `CostOf` holds no deposits to release.
		let motions = pallet_collective::Proposals::<T, I>::take().len();
		let removed = pallet_collective::ProposalOf::<T, I>::clear(u32::MAX, None).unique as u64 +
			pallet_collective::Voting::<T, I>::clear(u32::MAX, None).unique as u64 +
			pallet_collective::CostOf::<T, I>::clear(u32::MAX, None).unique as u64;
		StorageVersion::new(5).put::<pallet_collective::Pallet<T, I>>();
		// The cleared motions leave no event, so this is their only trace.
		log::info!(
			target: "runtime::collective",
			"{}: cleared {} in-flight motions, storage version set to 5",
			<pallet_collective::Pallet<T, I> as PalletInfoAccess>::name(),
			motions,
		);
		db.reads_writes(2 + removed, 2 + removed)
	}
}

/// Records storage version `V` for pallet `P` when the on-chain one is behind, without touching any
/// data.
///
/// Only for pallets whose upstream migrations were never run although their data is already in
/// version `V`'s format (checked against live state before use). Never lowers a version.
///
/// A no-op once `P`'s in-code version is no longer `V`: a stale entry must not record a later
/// version and so make that version's upstream migration skip.
pub struct BackfillStorageVersion<T, P, const V: u16>(PhantomData<(T, P)>);

impl<T, P, const V: u16> OnRuntimeUpgrade for BackfillStorageVersion<T, P, V>
where
	T: frame_system::Config,
	P: GetStorageVersion<InCodeStorageVersion = StorageVersion> + PalletInfoAccess,
{
	fn on_runtime_upgrade() -> Weight {
		let db = T::DbWeight::get();
		let target = StorageVersion::new(V);
		if P::in_code_storage_version() != target || P::on_chain_storage_version() >= target {
			return db.reads(1);
		}
		target.put::<P>();
		db.reads_writes(1, 1)
	}
}

/// The dummy code every precompile address gets at genesis: `PUSH1 0 PUSH1 0 REVERT`.
/// Solidity checks `extcodesize` before a high-level call, so a precompile address
/// with no code can only be reached by a raw call or an EOA transaction.
pub const PRECOMPILE_CODE: [u8; 5] = [0x60, 0x00, 0x60, 0x00, 0xFD];

/// Gives every address in `Addresses` (a runtime's precompile set) the same dummy
/// code genesis gives it, if it has none yet. Precompiles added to an already
/// running chain otherwise have no code. Idempotent — an address that already has
/// code is left untouched — so it can stay wired in across upgrades.
pub struct EnsurePrecompileCode<Runtime, Addresses>(PhantomData<(Runtime, Addresses)>);

impl<Runtime, Addresses> OnRuntimeUpgrade for EnsurePrecompileCode<Runtime, Addresses>
where
	Runtime: pallet_evm::Config,
	Addresses: Get<Vec<H160>>,
{
	fn on_runtime_upgrade() -> Weight {
		let addresses = Addresses::get();
		let mut inserted = 0u64;
		for address in addresses.iter() {
			if !pallet_evm::AccountCodes::<Runtime>::contains_key(address) {
				// Same path genesis takes for `GenesisAccount { code, .. }`.
				let _ = pallet_evm::Pallet::<Runtime>::create_account(
					*address,
					PRECOMPILE_CODE.to_vec(),
					None,
				);
				inserted += 1;
			}
		}
		if inserted > 0 {
			log::info!(
				target: "runtime::precompiles",
				"EnsurePrecompileCode: inserted code at {} precompile address(es)",
				inserted
			);
		}
		// Per inserted address: account sufficients, code metadata, code.
		<Runtime as frame_system::Config>::DbWeight::get()
			.reads_writes(addresses.len() as u64 + inserted, inserted.saturating_mul(3))
	}
}
