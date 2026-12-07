use frame_support::{
	traits::{Get, GetStorageVersion, OnRuntimeUpgrade, PalletInfoAccess, StorageVersion},
	weights::Weight,
};
use sp_std::marker::PhantomData;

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
		pallet_collective::Proposals::<T, I>::kill();
		let removed = pallet_collective::ProposalOf::<T, I>::clear(u32::MAX, None).unique as u64 +
			pallet_collective::Voting::<T, I>::clear(u32::MAX, None).unique as u64 +
			pallet_collective::CostOf::<T, I>::clear(u32::MAX, None).unique as u64;
		StorageVersion::new(5).put::<pallet_collective::Pallet<T, I>>();
		db.reads_writes(1 + removed, 2 + removed)
	}
}

/// Records pallet `P`'s in-code storage version when the on-chain one is behind, without touching
/// any data.
///
/// Only for pallets whose upstream migrations were never run although their data is already in the
/// in-code format (checked against live state before use). Never lowers a version.
pub struct BackfillStorageVersion<T, P>(PhantomData<(T, P)>);

impl<T, P> OnRuntimeUpgrade for BackfillStorageVersion<T, P>
where
	T: frame_system::Config,
	P: GetStorageVersion<InCodeStorageVersion = StorageVersion> + PalletInfoAccess,
{
	fn on_runtime_upgrade() -> Weight {
		let db = T::DbWeight::get();
		let in_code = P::in_code_storage_version();
		if P::on_chain_storage_version() >= in_code {
			return db.reads(1);
		}
		in_code.put::<P>();
		db.reads_writes(1, 1)
	}
}
