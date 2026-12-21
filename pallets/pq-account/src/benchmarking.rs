//! Benchmarks for `pallet-pq-account`.
//!
//! Signature verification dominates every call, and an SLH-DSA-SHA2-192s verify costs several
//! ML-DSA-65 verifies, so the weights take the number of SLH-DSA signatures (`s`) as a
//! component. The signatures are made in the setup with real keys (`crate::testing::TestKey`).
//!
//! The key benchmarks measure the `do_*` functions, which the extrinsics and the precompile
//! share; `charge_storage` measures the native path's storage charge on its own, since the
//! precompile records storage gas instead.
//!
//! Generate the weights with `--steps 3 --output-analysis median-slopes`: three steps measure
//! `set_pq_key` at `s = 1` (every key addition), and min-squares fits `register_pq_keys` with a
//! base cost that undercounts registering both keys by ~110 µs.

#![cfg(feature = "runtime-benchmarks")]

use super::*;
use crate::testing::TestKey;
use alloc::vec;
use frame_benchmarking::v2::*;
use sp_runtime::traits::One;
use KeyRole::Routine;

fn new_key<T: Config>(who: &T::AccountId, key: &TestKey) -> NewPqKey {
	NewPqKey {
		scheme: key.scheme(),
		role: Routine,
		public: key.public().try_into().expect("scheme length"),
		pop_sig: key.sign(&Pallet::<T>::pop_message(who)).try_into().expect("scheme length"),
	}
}

/// Stores an ML-DSA and an SLH-DSA Routine key, without verifying anything.
fn store_keys<T: Config>(who: &T::AccountId, ml: &TestKey, slh: &TestKey) {
	let mut info = PqAccountInfo::default();
	for key in [ml, slh] {
		info.keys.try_push((key.scheme(), Routine)).expect("<= MAX_PQ_KEYS");
		PqPublicKeyOf::<T>::insert(who, key.scheme(), PqPublicKey::truncate_from(key.public()));
	}
	PqAccountOf::<T>::insert(who, info);
}

fn auth_sig<T: Config>(who: &T::AccountId, key: &TestKey, action: &AuthAction) -> PqSignature {
	let nonce = PqAccountOf::<T>::get(who).map_or(0, |a| a.nonce);
	key.sign(&Pallet::<T>::auth_message(who, nonce, action))
		.try_into()
		.expect("scheme length")
}

#[benchmarks]
mod benchmarks {
	use super::*;

	/// `m` ML-DSA keys and `s` SLH-DSA keys (one key per scheme).
	#[benchmark]
	fn register_pq_keys(m: Linear<0, 1>, s: Linear<0, 1>) -> Result<(), BenchmarkError> {
		let who: T::AccountId = whitelisted_caller();
		let mut keys = Vec::new();
		if m == 1 {
			keys.push(new_key::<T>(&who, &TestKey::ml(1)));
		}
		if s == 1 {
			keys.push(new_key::<T>(&who, &TestKey::slh(1)));
		}

		#[block]
		{
			Pallet::<T>::do_register_pq_keys(&who, keys)?;
		}

		assert_eq!(PqAccountOf::<T>::get(&who).expect("registered").keys.len(), (m + s) as usize);
		Ok(())
	}

	/// `s` of the two signatures (authorization, proof of possession) are SLH-DSA: the ML-DSA
	/// key is replaced by itself (0) or by the SLH-DSA key (1), or the SLH-DSA key replaces
	/// itself (2). Adding a key does the same reads and writes; only its charge differs.
	#[benchmark]
	fn set_pq_key(s: Linear<0, 2>) -> Result<(), BenchmarkError> {
		let who: T::AccountId = whitelisted_caller();
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		store_keys::<T>(&who, &ml, &slh);
		let auth = if s == 0 { &ml } else { &slh };
		let new = new_key::<T>(&who, &if s == 2 { TestKey::slh(2) } else { TestKey::ml(2) });
		let action = AuthAction::Set {
			scheme: new.scheme,
			role: new.role,
			public_hash: H256(sp_io::hashing::keccak_256(&new.public)),
		};
		let sig = auth_sig::<T>(&who, auth, &action);

		#[block]
		{
			Pallet::<T>::do_set_pq_key(&who, new, auth.scheme(), &sig)?;
		}

		assert_eq!(PqAccountOf::<T>::get(&who).expect("registered").nonce, 1);
		Ok(())
	}

	/// `s` = 1 if the authorizing key is SLH-DSA. Each key removes the other.
	#[benchmark]
	fn remove_pq_key(s: Linear<0, 1>) -> Result<(), BenchmarkError> {
		let who: T::AccountId = whitelisted_caller();
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		store_keys::<T>(&who, &ml, &slh);
		let (auth, removed) = if s == 1 { (&slh, &ml) } else { (&ml, &slh) };
		let sig = auth_sig::<T>(&who, auth, &AuthAction::Remove { scheme: removed.scheme() });

		#[block]
		{
			Pallet::<T>::do_remove_pq_key(&who, removed.scheme(), auth.scheme(), &sig)?;
		}

		assert!(PqPublicKeyOf::<T>::get(&who, removed.scheme()).is_none());
		Ok(())
	}

	/// A PQ transaction signature (`VerifyPqSignature`); `s` = 1 if the SLH-DSA key signed.
	#[benchmark]
	fn verify_pq_signature(s: Linear<0, 1>) -> Result<(), BenchmarkError> {
		let who: T::AccountId = whitelisted_caller();
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		store_keys::<T>(&who, &ml, &slh);
		let _ = <T as Config>::Currency::deposit(
			&who,
			<T as Config>::Currency::minimum_balance().saturating_add(One::one()),
			Precision::BestEffort,
		);
		let key = if s == 1 { &slh } else { &ml };
		let implication_hash = [7u8; 32];
		let sig = key.sign(&Pallet::<T>::tx_message(&who, &implication_hash, None));

		#[block]
		{
			Pallet::<T>::authorize_tx(&who, key.scheme(), &sig, None, &implication_hash, false)
				.map_err(|_| BenchmarkError::Stop("the signature does not verify"))?;
		}

		Ok(())
	}

	/// The native path's storage charge: withdraw and hand to `OnStorageCharge`.
	#[benchmark]
	fn charge_storage() -> Result<(), BenchmarkError> {
		let who: T::AccountId = whitelisted_caller();
		let amount = Pallet::<T>::storage_charge(2_014);
		let _ = <T as Config>::Currency::deposit(
			&who,
			amount.saturating_add(<T as Config>::Currency::minimum_balance()),
			Precision::BestEffort,
		);

		#[block]
		{
			Pallet::<T>::charge_storage(&who, 2_014)?;
		}

		assert_eq!(
			<T as Config>::Currency::balance(&who),
			<T as Config>::Currency::minimum_balance()
		);
		Ok(())
	}

	#[benchmark]
	fn set_scheme_status() -> Result<(), BenchmarkError> {
		let origin =
			T::GovernanceOrigin::try_successful_origin().map_err(|_| BenchmarkError::Weightless)?;

		#[extrinsic_call]
		_(origin as T::RuntimeOrigin, PqScheme::MlDsa65, false);

		assert_eq!(DisabledSchemes::<T>::get().to_vec(), vec![PqScheme::MlDsa65]);
		Ok(())
	}

	impl_benchmark_test_suite!(Pallet, crate::mock::new_test_ext(), crate::mock::Test);
}
