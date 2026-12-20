#![cfg_attr(not(feature = "std"), no_std)]

//! # pallet-pq-account
//!
//! Phase 1 of "Pluggable Post-Quantum Signatures": existing accounts keep their H160 address
//! and register post-quantum public keys next to it while ECDSA is still safe.
//!
//! - An account holds at most one key per scheme ([`PqScheme`]). Each key has a role ([`KeyRole`]):
//!   Routine keys will sign ordinary transactions (Phase 2), Recovery keys only manage keys. At
//!   least one Routine key always remains; a Recovery key is optional.
//! - [`Pallet::register_pq_keys`] is the only call authorized by the account's ECDSA signature
//!   alone, and only for an account with no PQ keys yet (Legacy → Hybrid). Every later change
//!   ([`Pallet::set_pq_key`], [`Pallet::remove_pq_key`]) also needs `auth_sig`, a signature by one
//!   of the account's registered PQ keys over [`Pallet::auth_message`], so a stolen ECDSA key
//!   cannot change PQ keys.
//! - Every new key carries a proof of possession: a signature by that key over
//!   [`Pallet::pop_message`].
//! - Governance can turn a broken scheme off chain-wide ([`DisabledSchemes`]); its keys then cannot
//!   authorize anything and no new key of it can be registered.
//! - Storage is paid for in the fee, not with a deposit: the extrinsics withdraw `StorageFeePerByte
//!   × stored-byte growth` and hand it to `OnStorageCharge`. The EVM precompile instead records the
//!   same growth as EVM storage gas, so it calls the `do_*` functions, which do not charge.
//!
//! Phase 2 lets a Routine key sign transactions:
//!
//! - [`VerifyPqSignature`] is the first extension of a separate transaction extension pipeline
//!   (version 1, extrinsic v5 general transactions). It verifies the PQ signature and makes the
//!   account the signed origin, so any call can be sent; existing ECDSA (v4 signed) transactions
//!   are unchanged.
//! - [`Pallet::evm_call`] and [`Pallet::evm_create`] run the EVM from the signer's address, so a
//!   PQ-signed transaction can use contracts until Ethereum has a PQ transaction type. They serve
//!   only accounts with PQ keys, as their EVM calls are not visible to the Ethereum RPC.
//!
//! Design: "Pluggable Post-Quantum Signatures" (Phases 1 and 2).

extern crate alloc;

mod crypto;
mod extension;
pub mod weights;

#[cfg(feature = "runtime-benchmarks")]
mod benchmarking;
#[cfg(test)]
mod mock;
#[cfg(any(test, feature = "runtime-benchmarks"))]
pub mod testing;
#[cfg(test)]
mod tests;

pub use extension::VerifyPqSignature;
pub use pallet::*;
pub use weights::WeightInfo;

use alloc::vec::Vec;
use frame_support::{
	dispatch::{Pays, PostDispatchInfo},
	pallet_prelude::*,
	traits::{
		fungible::{Balanced, Credit, Inspect},
		tokens::{Fortitude, Precision, Preservation},
		OnUnbalanced,
	},
};
use frame_system::pallet_prelude::*;
use pallet_evm::{ExecutionInfo, ExitReason, GasWeightMapping, Runner, RunnerError};
use parity_scale_codec::{Decode, DecodeWithMemTracking, Encode, MaxEncodedLen};
use scale_info::TypeInfo;
use sp_core::{H160, H256, U256};
use sp_runtime::{
	traits::{Saturating, UniqueSaturatedInto, Zero},
	DispatchErrorWithPostInfo, SaturatedConversion,
};

/// Most keys one account can hold (at most one per scheme).
pub const MAX_PQ_KEYS: u32 = 4;
/// Longest public key of any supported scheme (ML-DSA-65).
pub const MAX_PQ_PUBLIC_KEY_LEN: u32 = 1_952;
/// Longest signature of any supported scheme (SLH-DSA-SHA2-192s).
pub const MAX_PQ_SIGNATURE_LEN: u32 = 16_224;
/// Most schemes governance can disable at once.
pub const MAX_DISABLED_SCHEMES: u32 = 16;

/// Domain tag of the proof-of-possession message.
pub const POP_DOMAIN: &[u8] = b"bifrost/pq-account/pop/v1";
/// Domain tag of the key-change authorization message.
pub const AUTH_DOMAIN: &[u8] = b"bifrost/pq-account/auth/v1";
/// Domain tag of the transaction message a Routine key signs.
pub const TX_DOMAIN: &[u8] = b"bifrost/pq-account/tx/v1";

pub type MaxPqKeys = ConstU32<MAX_PQ_KEYS>;
pub type PqPublicKey = BoundedVec<u8, ConstU32<MAX_PQ_PUBLIC_KEY_LEN>>;
pub type PqSignature = BoundedVec<u8, ConstU32<MAX_PQ_SIGNATURE_LEN>>;

/// A post-quantum signature scheme. Codec indexes are fixed and never reused, and are also the
/// precompile's `uint8 scheme`; index 0 is ECDSA secp256k1, which is not a PQ scheme and so does
/// not decode here.
#[derive(
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
	Clone,
	Copy,
	PartialEq,
	Eq,
	PartialOrd,
	Ord,
	Debug,
)]
pub enum PqScheme {
	/// ML-DSA-65 (FIPS 204, NIST category 3). Default for Routine keys.
	#[codec(index = 1)]
	MlDsa65,
	/// SLH-DSA-SHA2-192s (FIPS 205, NIST category 3). Default for Recovery keys.
	#[codec(index = 2)]
	SlhDsaSha2_192s,
}

/// What a key is allowed to do. See the permission table in the design doc. Codec indexes are
/// also the precompile's `uint8 role`.
#[derive(
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
	Clone,
	Copy,
	PartialEq,
	Eq,
	Debug,
)]
pub enum KeyRole {
	/// Signs ordinary transactions (from Phase 2) and may manage Routine keys.
	#[codec(index = 0)]
	Routine,
	/// Manages keys only; never signs ordinary transactions.
	#[codec(index = 1)]
	Recovery,
}

/// Which signatures each action needs. Only `Default` exists; the field is stored from the
/// start so new rules are an enum variant, not a migration.
#[derive(
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
	Clone,
	Copy,
	PartialEq,
	Eq,
	Default,
	Debug,
)]
pub enum PqPolicy {
	#[default]
	#[codec(index = 0)]
	Default,
}

/// Per-account header. Gate checks read only this; public keys live in [`PqPublicKeyOf`].
#[derive(Encode, Decode, MaxEncodedLen, TypeInfo, Clone, PartialEq, Eq, Default, Debug)]
pub struct PqAccountInfo {
	/// Registered keys, one per scheme.
	pub keys: BoundedVec<(PqScheme, KeyRole), MaxPqKeys>,
	pub policy: PqPolicy,
	/// Set by `disable_ecdsa` (Phase 2). Always `false` in Phase 1.
	pub ecdsa_disabled: bool,
	/// Bumped by every key change; part of the `auth_sig` message so it cannot be replayed.
	pub nonce: u32,
}

impl PqAccountInfo {
	pub fn role_of(&self, scheme: PqScheme) -> Option<KeyRole> {
		self.keys.iter().find(|(s, _)| *s == scheme).map(|(_, r)| *r)
	}

	fn has_role(&self, role: KeyRole) -> bool {
		self.keys.iter().any(|(_, r)| *r == role)
	}
}

/// A key to register, with its proof of possession.
#[derive(
	Encode, Decode, DecodeWithMemTracking, MaxEncodedLen, TypeInfo, Clone, PartialEq, Eq, Debug,
)]
pub struct NewPqKey {
	pub scheme: PqScheme,
	pub role: KeyRole,
	pub public: PqPublicKey,
	/// Signature by `public` over [`Pallet::pop_message`] for the registering account.
	pub pop_sig: PqSignature,
}

/// The key change an `auth_sig` approves. SCALE-encoded at the end of [`Pallet::auth_message`].
#[derive(Encode, Decode, TypeInfo, Clone, PartialEq, Eq, Debug)]
pub enum AuthAction {
	/// Add a key, or replace the key of the same scheme. `public_hash` is keccak-256 of the
	/// new public key.
	#[codec(index = 0)]
	Set { scheme: PqScheme, role: KeyRole, public_hash: H256 },
	#[codec(index = 1)]
	Remove { scheme: PqScheme },
}

#[frame_support::pallet]
pub mod pallet {
	use super::*;

	const STORAGE_VERSION: StorageVersion = StorageVersion::new(0);

	#[pallet::pallet]
	#[pallet::storage_version(STORAGE_VERSION)]
	pub struct Pallet<T>(_);

	pub type BalanceOf<T> =
		<<T as Config>::Currency as Inspect<<T as frame_system::Config>::AccountId>>::Balance;

	/// `pallet_evm` and an `AccountId` that is its address serve `evm_call` and `evm_create`.
	#[pallet::config]
	pub trait Config: frame_system::Config<AccountId: Into<H160>> + pallet_evm::Config {
		/// Pays the storage charge of the native calls.
		type Currency: Balanced<Self::AccountId>;

		/// Receives the storage charge. Wire to the same handler as EVM fees (`DealWithFees`).
		type OnStorageCharge: OnUnbalanced<Credit<Self::AccountId, <Self as Config>::Currency>>;

		/// Charge per stored byte. Wire to `GasLimitStorageGrowthRatio × EVM gas price` so the
		/// native and EVM paths cost the same for storage.
		type StorageFeePerByte: Get<BalanceOf<Self>>;

		/// May turn schemes off and on. Wire to root.
		type GovernanceOrigin: EnsureOrigin<Self::RuntimeOrigin>;

		type WeightInfo: WeightInfo;
	}

	/// Account header (Hybrid and PQ accounts).
	#[pallet::storage]
	pub type PqAccountOf<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, PqAccountInfo, OptionQuery>;

	/// Public keys, one per (account, scheme).
	#[pallet::storage]
	pub type PqPublicKeyOf<T: Config> = StorageDoubleMap<
		_,
		Blake2_128Concat,
		T::AccountId,
		Twox64Concat,
		PqScheme,
		PqPublicKey,
		OptionQuery,
	>;

	/// Schemes governance turned off. Their keys authorize nothing and cannot be registered.
	#[pallet::storage]
	pub type DisabledSchemes<T: Config> =
		StorageValue<_, BoundedVec<PqScheme, ConstU32<MAX_DISABLED_SCHEMES>>, ValueQuery>;

	#[pallet::event]
	#[pallet::generate_deposit(pub(crate) fn deposit_event)]
	pub enum Event<T: Config> {
		/// A key was added, or replaced the account's key of the same scheme.
		PqKeySet {
			account: T::AccountId,
			scheme: PqScheme,
			role: KeyRole,
		},
		PqKeyRemoved {
			account: T::AccountId,
			scheme: PqScheme,
		},
		/// `evm_call` ran. `succeeded` is false when the EVM reverted or failed; gas is still
		/// charged.
		EvmCalled {
			account: T::AccountId,
			target: H160,
			succeeded: bool,
		},
		/// `evm_create` ran. `address` is the contract's address, also when creation failed.
		EvmCreated {
			account: T::AccountId,
			address: H160,
			succeeded: bool,
		},
		SchemeStatusChanged {
			scheme: PqScheme,
			enabled: bool,
		},
	}

	#[pallet::error]
	pub enum Error<T> {
		/// The account already has PQ keys; change them with `set_pq_key`.
		AlreadyRegistered,
		/// The account has no PQ keys; register them with `register_pq_keys`.
		NotRegistered,
		/// No keys were given.
		NoKeys,
		/// More keys than `MAX_PQ_KEYS`.
		TooManyKeys,
		/// Two keys of the same scheme.
		DuplicateScheme,
		/// The account would be left without a Routine key.
		NoRoutineKey,
		/// The scheme is in `DisabledSchemes`.
		SchemeDisabled,
		/// The public key length does not match the scheme.
		BadPublicKeyLength,
		/// The signature length does not match the scheme.
		BadSignatureLength,
		/// The proof of possession does not verify under the new key.
		InvalidProofOfPossession,
		/// The account has no key of `auth_scheme`.
		AuthKeyNotRegistered,
		/// `auth_sig` does not verify (wrong key, wrong action or a used nonce).
		InvalidAuthSignature,
		/// The change touches a Recovery key, so it needs a Recovery key's `auth_sig`.
		RecoveryKeyRequired,
		/// The account has no key of this scheme.
		KeyNotFound,
		/// The account's key-change nonce is exhausted.
		NonceOverflow,
		/// `DisabledSchemes` is full.
		TooManyDisabledSchemes,
		/// Only an account with PQ keys may call the EVM through `evm_call` and `evm_create`.
		NotPqAccount,
	}

	#[pallet::call]
	impl<T: Config> Pallet<T> {
		/// Registers the first PQ keys of a Legacy account, authorized by its ECDSA signature.
		/// Several keys may be given (one per scheme); at least one must be Routine, and each
		/// must carry a proof of possession.
		#[pallet::call_index(0)]
		#[pallet::weight(
			Pallet::<T>::register_weight(keys).saturating_add(<T as Config>::WeightInfo::charge_storage())
		)]
		pub fn register_pq_keys(
			origin: OriginFor<T>,
			keys: BoundedVec<NewPqKey, MaxPqKeys>,
		) -> DispatchResult {
			let who = ensure_signed(origin)?;
			let growth = Self::do_register_pq_keys(&who, keys.into_inner())?;
			Self::charge_storage(&who, growth)
		}

		/// Adds a key, or replaces the account's key of the same scheme. `auth_sig` is a
		/// signature by the account's `auth_scheme` key over
		/// `auth_message(account, nonce, Set { scheme, role, keccak256(public) })`.
		#[pallet::call_index(1)]
		#[pallet::weight(
			<T as Config>::WeightInfo::set_pq_key(slh_count([*scheme, *auth_scheme]))
				.saturating_add(<T as Config>::WeightInfo::charge_storage())
		)]
		pub fn set_pq_key(
			origin: OriginFor<T>,
			scheme: PqScheme,
			role: KeyRole,
			public: PqPublicKey,
			pop_sig: PqSignature,
			auth_scheme: PqScheme,
			auth_sig: PqSignature,
		) -> DispatchResultWithPostInfo {
			let who = ensure_signed(origin)?;
			let growth = Self::do_set_pq_key(
				&who,
				NewPqKey { scheme, role, public, pop_sig },
				auth_scheme,
				&auth_sig,
			)?;
			if growth == 0 {
				// A same-scheme replacement: nothing to charge, so refund that weight.
				return Ok(Some(<T as Config>::WeightInfo::set_pq_key(slh_count([
					scheme,
					auth_scheme,
				])))
				.into());
			}
			Self::charge_storage(&who, growth)?;
			Ok(().into())
		}

		/// Removes the account's key of `scheme`. The last Routine key cannot be removed.
		#[pallet::call_index(2)]
		#[pallet::weight(<T as Config>::WeightInfo::remove_pq_key(slh_count([*auth_scheme])))]
		pub fn remove_pq_key(
			origin: OriginFor<T>,
			scheme: PqScheme,
			auth_scheme: PqScheme,
			auth_sig: PqSignature,
		) -> DispatchResult {
			let who = ensure_signed(origin)?;
			Self::do_remove_pq_key(&who, scheme, auth_scheme, &auth_sig)
		}

		/// Turns a scheme off chain-wide (`enabled = false`) or back on.
		#[pallet::call_index(3)]
		#[pallet::weight(<T as Config>::WeightInfo::set_scheme_status())]
		pub fn set_scheme_status(
			origin: OriginFor<T>,
			scheme: PqScheme,
			enabled: bool,
		) -> DispatchResult {
			T::GovernanceOrigin::ensure_origin(origin)?;
			let changed = DisabledSchemes::<T>::try_mutate(|disabled| -> Result<bool, Error<T>> {
				let pos = disabled.iter().position(|s| *s == scheme);
				Ok(match (enabled, pos) {
					(true, Some(i)) => {
						disabled.remove(i);
						true
					},
					(false, None) => {
						disabled
							.try_push(scheme)
							.map_err(|_| Error::<T>::TooManyDisabledSchemes)?;
						true
					},
					_ => false,
				})
			})?;
			if changed {
				Self::deposit_event(Event::SchemeStatusChanged { scheme, enabled });
			}
			Ok(())
		}

		/// Calls `target` in the EVM from the signer's address, as an Ethereum transaction
		/// would: the EVM charges `gas_limit × gas price` up front and refunds the unused gas.
		/// The extrinsic still pays its own length and weight fee. It is not visible to the
		/// Ethereum RPC, so only an account with PQ keys may use it; others send Ethereum
		/// transactions.
		///
		/// It uses two account nonces: the extrinsic's (`CheckNonce`) and the EVM's.
		#[pallet::call_index(4)]
		#[pallet::weight(Pallet::<T>::evm_weight(*gas_limit))]
		pub fn evm_call(
			origin: OriginFor<T>,
			target: H160,
			input: Vec<u8>,
			value: U256,
			gas_limit: u64,
			max_fee_per_gas: U256,
			max_priority_fee_per_gas: Option<U256>,
			access_list: Vec<(H160, Vec<H256>)>,
		) -> DispatchResultWithPostInfo {
			let who = ensure_signed(origin)?;
			Self::ensure_pq_account(&who)?;
			let result = <T as pallet_evm::Config>::Runner::call(
				who.clone().into(),
				target,
				input,
				value,
				gas_limit,
				Some(max_fee_per_gas),
				max_priority_fee_per_gas,
				None,
				access_list,
				Vec::new(),
				true,
				true,
				None,
				None,
				None,
				<T as pallet_evm::Config>::config(),
			);
			let (succeeded, _, post_info) = Self::evm_outcome(result)?;
			Self::deposit_event(Event::EvmCalled { account: who, target, succeeded });
			Ok(post_info)
		}

		/// Creates a contract from `init` in the EVM from the signer's address, as an Ethereum
		/// transaction would. Fees and nonces as in [`Self::evm_call`]; the address derives from
		/// the account's nonce after `CheckNonce`, and is in [`Event::EvmCreated`].
		#[pallet::call_index(5)]
		#[pallet::weight(Pallet::<T>::evm_weight(*gas_limit))]
		pub fn evm_create(
			origin: OriginFor<T>,
			init: Vec<u8>,
			value: U256,
			gas_limit: u64,
			max_fee_per_gas: U256,
			max_priority_fee_per_gas: Option<U256>,
			access_list: Vec<(H160, Vec<H256>)>,
		) -> DispatchResultWithPostInfo {
			let who = ensure_signed(origin)?;
			Self::ensure_pq_account(&who)?;
			let result = <T as pallet_evm::Config>::Runner::create(
				who.clone().into(),
				init,
				value,
				gas_limit,
				Some(max_fee_per_gas),
				max_priority_fee_per_gas,
				None,
				access_list,
				Vec::new(),
				true,
				true,
				None,
				None,
				<T as pallet_evm::Config>::config(),
			);
			let (succeeded, address, post_info) = Self::evm_outcome(result)?;
			Self::deposit_event(Event::EvmCreated { account: who, address, succeeded });
			Ok(post_info)
		}
	}

	impl<T: Config> Pallet<T> {
		/// Message every new key signs to prove possession:
		/// `POP_DOMAIN ‖ genesis_hash ‖ account`.
		pub fn pop_message(who: &T::AccountId) -> Vec<u8> {
			let mut msg = POP_DOMAIN.to_vec();
			msg.extend(Self::genesis_hash().encode());
			msg.extend(who.encode());
			msg
		}

		/// Message an authorized key signs to approve a key change:
		/// `AUTH_DOMAIN ‖ genesis_hash ‖ account ‖ nonce (u32 LE) ‖ SCALE(action)`.
		pub fn auth_message(who: &T::AccountId, nonce: u32, action: &AuthAction) -> Vec<u8> {
			let mut msg = AUTH_DOMAIN.to_vec();
			msg.extend(Self::genesis_hash().encode());
			msg.extend(who.encode());
			msg.extend(nonce.encode());
			msg.extend(action.encode());
			msg
		}

		/// Message a Routine key signs to authorize a transaction:
		/// `TX_DOMAIN ‖ account ‖ implication_hash`. `implication_hash` is blake2-256 of what the
		/// extensions after [`VerifyPqSignature`] sign over: the extension version, the call and
		/// those extensions' data (genesis hash, spec version, era, nonce, tip, …).
		pub fn tx_message(who: &T::AccountId, implication_hash: &[u8; 32]) -> Vec<u8> {
			let mut msg = TX_DOMAIN.to_vec();
			msg.extend(who.encode());
			msg.extend(implication_hash);
			msg
		}

		/// Checks a PQ transaction signature by `who`'s key of `scheme`. A Recovery key may
		/// only sign key management (`manages_keys`). The checks before the verify are cheap
		/// and cover an unregistered or unfunded sender, so it cannot make the node verify.
		pub fn authorize_tx(
			who: &T::AccountId,
			scheme: PqScheme,
			sig: &[u8],
			implication_hash: &[u8; 32],
			manages_keys: bool,
		) -> Result<(), TransactionValidityError> {
			let header = PqAccountOf::<T>::get(who).ok_or(InvalidTransaction::BadSigner)?;
			let role = header.role_of(scheme).ok_or(InvalidTransaction::BadSigner)?;
			if role == KeyRole::Recovery && !manages_keys {
				return Err(InvalidTransaction::BadSigner.into());
			}
			if DisabledSchemes::<T>::get().contains(&scheme) {
				return Err(InvalidTransaction::BadSigner.into());
			}
			if sig.len() != scheme.signature_len() {
				return Err(InvalidTransaction::BadProof.into());
			}
			if <T as Config>::Currency::balance(who).is_zero() {
				return Err(InvalidTransaction::Payment.into());
			}
			let public =
				PqPublicKeyOf::<T>::get(who, scheme).ok_or(InvalidTransaction::BadSigner)?;
			if !scheme.verify(&public, &Self::tx_message(who, implication_hash), sig) {
				return Err(InvalidTransaction::BadProof.into());
			}
			Ok(())
		}

		/// Weight of [`Self::do_register_pq_keys`] for `keys`.
		pub fn register_weight(keys: &[NewPqKey]) -> Weight {
			let slh = slh_count(keys.iter().map(|k| k.scheme));
			<T as Config>::WeightInfo::register_pq_keys(
				(keys.len() as u32).saturating_sub(slh),
				slh,
			)
		}

		/// The storage charge for `bytes` of growth.
		pub fn storage_charge(bytes: u64) -> BalanceOf<T> {
			T::StorageFeePerByte::get().saturating_mul(bytes.saturated_into())
		}

		/// [`Self::register_pq_keys`] without the storage charge. Returns the stored-byte growth.
		pub fn do_register_pq_keys(
			who: &T::AccountId,
			keys: Vec<NewPqKey>,
		) -> Result<u64, DispatchError> {
			ensure!(!PqAccountOf::<T>::contains_key(who), Error::<T>::AlreadyRegistered);
			ensure!(!keys.is_empty(), Error::<T>::NoKeys);
			ensure!(keys.iter().any(|k| k.role == KeyRole::Routine), Error::<T>::NoRoutineKey);

			// Cheap checks for every key before any signature is verified.
			let disabled = DisabledSchemes::<T>::get();
			let mut header = PqAccountInfo::default();
			for key in &keys {
				ensure!(header.role_of(key.scheme).is_none(), Error::<T>::DuplicateScheme);
				Self::check_new_key_shape(key, &disabled)?;
				header
					.keys
					.try_push((key.scheme, key.role))
					.map_err(|_| Error::<T>::TooManyKeys)?;
			}
			let pop = Self::pop_message(who);
			for key in &keys {
				ensure!(
					key.scheme.verify(&key.public, &pop, &key.pop_sig),
					Error::<T>::InvalidProofOfPossession
				);
			}

			let mut growth = header.encoded_size();
			PqAccountOf::<T>::insert(who, header);
			for key in keys {
				growth += key.public.encoded_size();
				PqPublicKeyOf::<T>::insert(who, key.scheme, key.public);
				Self::deposit_event(Event::PqKeySet {
					account: who.clone(),
					scheme: key.scheme,
					role: key.role,
				});
			}
			Ok(growth as u64)
		}

		/// [`Self::set_pq_key`] without the storage charge. Returns the stored-byte growth.
		pub fn do_set_pq_key(
			who: &T::AccountId,
			new: NewPqKey,
			auth_scheme: PqScheme,
			auth_sig: &[u8],
		) -> Result<u64, DispatchError> {
			let mut header = PqAccountOf::<T>::get(who).ok_or(Error::<T>::NotRegistered)?;
			let auth_role = header.role_of(auth_scheme).ok_or(Error::<T>::AuthKeyNotRegistered)?;
			let old_role = header.role_of(new.scheme);

			// A Recovery key may be added by a Routine key only while the account has none.
			let touches_recovery = old_role == Some(KeyRole::Recovery) ||
				(new.role == KeyRole::Recovery && header.has_role(KeyRole::Recovery));
			ensure!(
				!touches_recovery || auth_role == KeyRole::Recovery,
				Error::<T>::RecoveryKeyRequired
			);

			let before =
				header.encoded_size() + old_role.map_or(0, |_| encoded_public_key_size(new.scheme));
			match header.keys.iter_mut().find(|(s, _)| *s == new.scheme) {
				Some(entry) => entry.1 = new.role,
				None => header
					.keys
					.try_push((new.scheme, new.role))
					.map_err(|_| Error::<T>::TooManyKeys)?,
			}
			ensure!(header.has_role(KeyRole::Routine), Error::<T>::NoRoutineKey);

			let disabled = DisabledSchemes::<T>::get();
			Self::check_auth_shape(auth_scheme, auth_sig, &disabled)?;
			Self::check_new_key_shape(&new, &disabled)?;

			let action = AuthAction::Set {
				scheme: new.scheme,
				role: new.role,
				public_hash: H256(sp_io::hashing::keccak_256(&new.public)),
			};
			Self::verify_auth(who, &header, auth_scheme, auth_sig, &action)?;
			ensure!(
				new.scheme.verify(&new.public, &Self::pop_message(who), &new.pop_sig),
				Error::<T>::InvalidProofOfPossession
			);

			header.nonce = header.nonce.checked_add(1).ok_or(Error::<T>::NonceOverflow)?;
			let after = header.encoded_size() + new.public.encoded_size();
			PqAccountOf::<T>::insert(who, header);
			PqPublicKeyOf::<T>::insert(who, new.scheme, new.public);
			Self::deposit_event(Event::PqKeySet {
				account: who.clone(),
				scheme: new.scheme,
				role: new.role,
			});
			Ok(after.saturating_sub(before) as u64)
		}

		/// [`Self::remove_pq_key`]. Removal never grows storage, so there is nothing to charge.
		pub fn do_remove_pq_key(
			who: &T::AccountId,
			scheme: PqScheme,
			auth_scheme: PqScheme,
			auth_sig: &[u8],
		) -> DispatchResult {
			let mut header = PqAccountOf::<T>::get(who).ok_or(Error::<T>::NotRegistered)?;
			let auth_role = header.role_of(auth_scheme).ok_or(Error::<T>::AuthKeyNotRegistered)?;
			let old_role = header.role_of(scheme).ok_or(Error::<T>::KeyNotFound)?;
			ensure!(
				old_role != KeyRole::Recovery || auth_role == KeyRole::Recovery,
				Error::<T>::RecoveryKeyRequired
			);
			header.keys.retain(|(s, _)| *s != scheme);
			ensure!(header.has_role(KeyRole::Routine), Error::<T>::NoRoutineKey);

			Self::check_auth_shape(auth_scheme, auth_sig, &DisabledSchemes::<T>::get())?;
			Self::verify_auth(who, &header, auth_scheme, auth_sig, &AuthAction::Remove { scheme })?;

			header.nonce = header.nonce.checked_add(1).ok_or(Error::<T>::NonceOverflow)?;
			PqAccountOf::<T>::insert(who, header);
			PqPublicKeyOf::<T>::remove(who, scheme);
			Self::deposit_event(Event::PqKeyRemoved { account: who.clone(), scheme });
			Ok(())
		}

		fn genesis_hash() -> T::Hash {
			frame_system::Pallet::<T>::block_hash(BlockNumberFor::<T>::zero())
		}

		fn check_new_key_shape(key: &NewPqKey, disabled: &[PqScheme]) -> DispatchResult {
			ensure!(!disabled.contains(&key.scheme), Error::<T>::SchemeDisabled);
			ensure!(
				key.public.len() == key.scheme.public_key_len(),
				Error::<T>::BadPublicKeyLength
			);
			ensure!(
				key.pop_sig.len() == key.scheme.signature_len(),
				Error::<T>::BadSignatureLength
			);
			Ok(())
		}

		fn check_auth_shape(scheme: PqScheme, sig: &[u8], disabled: &[PqScheme]) -> DispatchResult {
			ensure!(!disabled.contains(&scheme), Error::<T>::SchemeDisabled);
			ensure!(sig.len() == scheme.signature_len(), Error::<T>::BadSignatureLength);
			Ok(())
		}

		/// `header` may already hold the pending change; only its `nonce` is read here.
		fn verify_auth(
			who: &T::AccountId,
			header: &PqAccountInfo,
			auth_scheme: PqScheme,
			auth_sig: &[u8],
			action: &AuthAction,
		) -> DispatchResult {
			let public = PqPublicKeyOf::<T>::get(who, auth_scheme)
				.ok_or(Error::<T>::AuthKeyNotRegistered)?;
			let msg = Self::auth_message(who, header.nonce, action);
			ensure!(auth_scheme.verify(&public, &msg, auth_sig), Error::<T>::InvalidAuthSignature);
			Ok(())
		}

		/// Weight of `evm_call` and `evm_create`: the gas limit's, plus the PQ account check.
		fn evm_weight(gas_limit: u64) -> Weight {
			<T as pallet_evm::Config>::GasWeightMapping::gas_to_weight(gas_limit, true)
				.saturating_add(T::DbWeight::get().reads(1))
		}

		/// Fails with only the check's weight, so the gas limit's weight is not taken from the
		/// block.
		fn ensure_pq_account(
			who: &T::AccountId,
		) -> Result<(), DispatchErrorWithPostInfo<PostDispatchInfo>> {
			if PqAccountOf::<T>::contains_key(who) {
				return Ok(());
			}
			Err(DispatchErrorWithPostInfo {
				post_info: PostDispatchInfo {
					actual_weight: Some(T::DbWeight::get().reads(1)),
					pays_fee: Pays::Yes,
				},
				error: Error::<T>::NotPqAccount.into(),
			})
		}

		/// Turns a runner result into the call's result, as `pallet_evm::call` does, except that
		/// the extrinsic pays (`Pays::Yes`): its length fee covers the PQ signature. The weight
		/// fee charges the EVM's weight a second time, which is negligible next to the gas fee.
		fn evm_outcome<V, E: Into<DispatchError>>(
			result: Result<ExecutionInfo<V>, RunnerError<E>>,
		) -> Result<(bool, V, PostDispatchInfo), DispatchErrorWithPostInfo<PostDispatchInfo>>
		{
			let check = T::DbWeight::get().reads(1);
			let info = result.map_err(|e| DispatchErrorWithPostInfo {
				post_info: PostDispatchInfo {
					actual_weight: Some(e.weight.saturating_add(check)),
					pays_fee: Pays::Yes,
				},
				error: e.error.into(),
			})?;
			let mut weight = <T as pallet_evm::Config>::GasWeightMapping::gas_to_weight(
				info.used_gas.standard.unique_saturated_into(),
				true,
			);
			if let Some(proof_size) = info.weight_info.and_then(|w| w.proof_size_usage) {
				*weight.proof_size_mut() = proof_size;
			}
			let succeeded = matches!(info.exit_reason, ExitReason::Succeed(_));
			Ok((
				succeeded,
				info.value,
				PostDispatchInfo {
					actual_weight: Some(weight.saturating_add(check)),
					pays_fee: Pays::Yes,
				},
			))
		}

		pub(crate) fn charge_storage(who: &T::AccountId, bytes: u64) -> DispatchResult {
			let amount = Self::storage_charge(bytes);
			if amount.is_zero() {
				return Ok(());
			}
			let credit = <T as Config>::Currency::withdraw(
				who,
				amount,
				Precision::Exact,
				Preservation::Preserve,
				Fortitude::Polite,
			)?;
			// `on_unbalanceds`, as transaction-payment calls it: the runtime's `DealWithFees`
			// implements only that, so `on_unbalanced` would drop (burn) the whole charge.
			T::OnStorageCharge::on_unbalanceds(core::iter::once(credit));
			Ok(())
		}
	}
}

/// How many of `schemes` are SLH-DSA. The weight functions take this count: one SLH-DSA verify
/// costs several ML-DSA verifies, so a fixed worst case would overcharge ML-DSA users.
pub fn slh_count(schemes: impl IntoIterator<Item = PqScheme>) -> u32 {
	schemes.into_iter().filter(|s| *s == PqScheme::SlhDsaSha2_192s).count() as u32
}

/// Encoded size of a stored public key of `scheme` (compact length prefix + bytes).
fn encoded_public_key_size(scheme: PqScheme) -> usize {
	let len = scheme.public_key_len();
	parity_scale_codec::Compact(len as u32).encoded_size() + len
}
