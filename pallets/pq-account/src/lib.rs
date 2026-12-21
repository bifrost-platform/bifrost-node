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
//! - [`Pallet::transact`] carries a PQ-signed Ethereum transaction sent through
//!   `eth_sendRawTransaction` (see [`eth`]). It is self-contained like `pallet_ethereum`'s
//!   `transact`: it runs through the same pool and block checks and lands in the EVM block with its
//!   receipt and logs. Its extra intrinsic gas ([`Pallet::tx_extra_gas`]) pays for the signature
//!   verify and size.
//!
//! An account can also start with a PQ key and no ECDSA key: its address is [`pq_address`] of
//! the key, and its first transaction, on either path, carries the key and initializes the account
//! with it as the Routine key (see [`Pallet::signer_key`]). The account pays the key's storage as
//! the native calls do: a storage charge on the Substrate path, storage gas on the Ethereum one.
//!
//! Design: "Pluggable Post-Quantum Signatures" (Phases 1 and 2) and "PQ transactions over the
//! Ethereum RPC".

extern crate alloc;

mod crypto;
pub mod eth;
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
use ethereum::{EIP1559Transaction, TransactionAction, TransactionV3};
use frame_support::{
	dispatch::{DispatchInfo, PostDispatchInfo},
	pallet_prelude::*,
	traits::{
		fungible::{Balanced, Credit, Inspect},
		tokens::{Fortitude, Precision, Preservation},
		OnUnbalanced,
	},
};
use frame_system::{pallet_prelude::*, CheckWeight};
use pallet_evm::{GasWeightMapping, TransactionValidationError};
use parity_scale_codec::{Decode, DecodeWithMemTracking, Encode, MaxEncodedLen};
use scale_info::TypeInfo;
use sp_core::{H160, H256, U256};
use sp_runtime::{
	traits::{DispatchInfoOf, Dispatchable, Saturating, UniqueSaturatedInto, Zero},
	transaction_validity::TransactionValidity,
	SaturatedConversion,
};

/// Most keys one account can hold (at most one per scheme).
pub const MAX_PQ_KEYS: u32 = 4;
/// Longest public key of any supported scheme (ML-DSA-65).
pub const MAX_PQ_PUBLIC_KEY_LEN: u32 = 1_952;
/// Longest signature of any supported scheme (SLH-DSA-SHA2-192s).
pub const MAX_PQ_SIGNATURE_LEN: u32 = 16_224;
/// Most schemes governance can disable at once.
pub const MAX_DISABLED_SCHEMES: u32 = 16;
/// Gas per byte of PQ signature in [`Pallet::tx_extra_gas`]: calldata's non-zero-byte price.
pub const SIGNATURE_GAS_PER_BYTE: u64 = 16;

/// Domain tag of the proof-of-possession message.
pub const POP_DOMAIN: &[u8] = b"bifrost/pq-account/pop/v1";
/// Domain tag of the key-change authorization message.
pub const AUTH_DOMAIN: &[u8] = b"bifrost/pq-account/auth/v1";
/// Domain tag of the transaction message a Routine key signs.
pub const TX_DOMAIN: &[u8] = b"bifrost/pq-account/tx/v1";
/// Domain tag of a PQ account's address ([`pq_address`]).
pub const ADDRESS_DOMAIN: &[u8] = b"bifrost/pq-account/address/v1";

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
	/// Set for an account that started with a PQ key (no ECDSA key exists for its address), and
	/// later by `disable_ecdsa`.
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

	/// `pallet_ethereum` checks and applies [`Pallet::transact`]'s block record, whose sender
	/// (an H160) is the account.
	#[pallet::config]
	pub trait Config:
		frame_system::Config<AccountId: From<H160>> + pallet_ethereum::Config
	{
		/// Pays the storage charge of the native calls.
		type Currency: Balanced<Self::AccountId>;

		/// Receives the storage charge. Wire to the same handler as EVM fees (`DealWithFees`).
		type OnStorageCharge: OnUnbalanced<Credit<Self::AccountId, <Self as Config>::Currency>>;

		/// Charge per stored byte. Wire to `GasLimitStorageGrowthRatio × EVM gas price` so the
		/// native and EVM paths cost the same for storage.
		type StorageFeePerByte: Get<BalanceOf<Self>>;

		/// May turn schemes off and on. Wire to root.
		type GovernanceOrigin: EnsureOrigin<Self::RuntimeOrigin>;

		/// The origin a self-contained [`Pallet::transact`] is dispatched with. Wire to
		/// `pallet_ethereum::EnsureEthereumTransaction`.
		type EthereumOrigin: EnsureOrigin<Self::RuntimeOrigin, Success = H160>;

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

		/// A PQ-signed Ethereum transaction (see [`eth`]): `transaction` is its block record,
		/// `signature` the PQ signature over [`eth::signing_message`] and `public` the key a new
		/// PQ account's first transactions carry. Only self-contained: the signature is verified
		/// before dispatch, and `pallet_ethereum` applies the record with
		/// [`Pallet::transaction_extra_gas`] added to the intrinsic gas. Fees and the nonce are
		/// taken in the EVM, as for any Ethereum transaction.
		#[pallet::call_index(4)]
		#[pallet::weight(<T as pallet_evm::Config>::GasWeightMapping::gas_to_weight(
			transaction.gas_limit.unique_saturated_into(),
			true,
		))]
		pub fn transact(
			origin: OriginFor<T>,
			transaction: EIP1559Transaction,
			// Verified in `check_self_contained`; kept here as the transaction's signature.
			_signature: PqSignature,
			public: Option<PqPublicKey>,
		) -> DispatchResultWithPostInfo {
			let source = T::EthereumOrigin::ensure_origin(origin)?;
			let scheme = match eth::record_sender(&transaction) {
				Some((from, scheme)) if from == source => scheme,
				_ => return Err(DispatchError::BadOrigin.into()),
			};
			let who = T::AccountId::from(source);
			let attached = public.is_some();
			let init = attached && !PqAccountOf::<T>::contains_key(&who);
			if let (true, Some(public)) = (init, public) {
				// The signature was verified with it; its address is checked again because it is
				// about to be stored.
				Self::signer_key(&who, scheme, Some(&public))
					.map_err(|_| DispatchError::BadOrigin)?;
				// Before the EVM runs, so the key stays even if the transaction reverts.
				Self::init_account(&who, scheme, public);
			}
			pallet_ethereum::Pallet::<T>::apply_transaction_with_config(
				source,
				TransactionV3::EIP1559(transaction),
				Self::evm_config(Self::transaction_extra_gas(scheme, attached, init)),
			)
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
		/// `TX_DOMAIN ‖ account ‖ implication_hash ‖ attached`. `implication_hash` is blake2-256
		/// of what the extensions after [`VerifyPqSignature`] sign over: the extension version,
		/// the call and those extensions' data (genesis hash, spec version, era, nonce, tip, …).
		/// `attached` is the public key the transaction carries, if any, so no one else can add
		/// one and make the sender pay for its bytes.
		pub fn tx_message(
			who: &T::AccountId,
			implication_hash: &[u8; 32],
			attached: Option<&[u8]>,
		) -> Vec<u8> {
			let mut msg = TX_DOMAIN.to_vec();
			msg.extend(who.encode());
			msg.extend(implication_hash);
			msg.extend(attached.unwrap_or_default());
			msg
		}

		/// Checks a PQ transaction signature by `who`'s key of `scheme`, or by `attached` (see
		/// [`Self::signer_key`]). A Recovery key may only sign key management (`manages_keys`).
		/// The checks before the verify are cheap and cover an unknown or unfunded sender, so it
		/// cannot make the node verify. Returns whether the transaction initializes the account;
		/// such an account must also hold more than the storage charge, which
		/// [`VerifyPqSignature`] takes after the fee and the call.
		pub fn authorize_tx(
			who: &T::AccountId,
			scheme: PqScheme,
			sig: &[u8],
			attached: Option<&PqPublicKey>,
			implication_hash: &[u8; 32],
			manages_keys: bool,
		) -> Result<bool, TransactionValidityError> {
			let key = Self::signer_key(who, scheme, attached)?;
			if key.role == KeyRole::Recovery && !manages_keys {
				return Err(InvalidTransaction::BadSigner.into());
			}
			if sig.len() != scheme.signature_len() {
				return Err(InvalidTransaction::BadProof.into());
			}
			let storage = if key.init {
				Self::storage_charge(init_storage_bytes(scheme))
			} else {
				Zero::zero()
			};
			if <T as Config>::Currency::balance(who) <= storage {
				return Err(InvalidTransaction::Payment.into());
			}
			let msg = Self::tx_message(who, implication_hash, attached.map(|key| &key[..]));
			if !scheme.verify(&key.public, &msg, sig) {
				return Err(InvalidTransaction::BadProof.into());
			}
			Ok(key.init)
		}

		/// The key that signs a PQ transaction by `who` with `scheme`. `attached` is a public
		/// key the transaction carries:
		/// - An account without keys needs it, and its address must be [`pq_address`] of it. The
		///   key then becomes the account's Routine key (`init`).
		/// - An account with keys accepts it only if it is the account's Routine key of `scheme`,
		///   so a wallet may attach it until it sees the account initialized; then it initializes
		///   nothing. Any other key is refused, a replaced one included, which is why an account's
		///   header is never removed.
		///
		/// Reads storage and hashes the key, but verifies no signature. Errors are `BadSigner`.
		pub fn signer_key(
			who: &T::AccountId,
			scheme: PqScheme,
			attached: Option<&PqPublicKey>,
		) -> Result<SignerKey, TransactionValidityError> {
			let bad_signer = InvalidTransaction::BadSigner;
			if DisabledSchemes::<T>::get().contains(&scheme) {
				return Err(bad_signer.into());
			}
			let Some(header) = PqAccountOf::<T>::get(who) else {
				let public = attached.ok_or(bad_signer)?;
				let address = pq_address(scheme, public);
				// EIP-3607: no code may live at a sender's address.
				if public.len() != scheme.public_key_len() ||
					T::AccountId::from(address) != *who ||
					pallet_evm::AccountCodes::<T>::contains_key(address)
				{
					return Err(bad_signer.into());
				}
				return Ok(SignerKey { public: public.clone(), role: KeyRole::Routine, init: true });
			};
			let role = header.role_of(scheme).ok_or(bad_signer)?;
			let public = PqPublicKeyOf::<T>::get(who, scheme).ok_or(bad_signer)?;
			if attached.is_some_and(|key| role != KeyRole::Routine || *key != public) {
				return Err(bad_signer.into());
			}
			Ok(SignerKey { public, role, init: false })
		}

		/// Stores `public` as the Routine key of a new PQ account (see [`Self::signer_key`]).
		/// ECDSA is disabled from the start: no ECDSA key exists for a [`pq_address`]. The caller
		/// takes the charge for [`init_storage_bytes`].
		pub fn init_account(who: &T::AccountId, scheme: PqScheme, public: PqPublicKey) {
			PqAccountOf::<T>::insert(who, init_header(scheme));
			PqPublicKeyOf::<T>::insert(who, scheme, public);
			Self::deposit_event(Event::PqKeySet {
				account: who.clone(),
				scheme,
				role: KeyRole::Routine,
			});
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

		/// Gas a PQ transaction of `scheme` pays on top of an Ethereum transaction's intrinsic
		/// gas: the signature verify's weight in gas, plus [`SIGNATURE_GAS_PER_BYTE`] per
		/// signature byte. Reads no storage. It is not refunded and shows in the receipt's
		/// `gasUsed`.
		pub fn tx_extra_gas(scheme: PqScheme) -> u64 {
			let verify = <T as Config>::WeightInfo::verify_pq_signature(slh_count([scheme]));
			<T as pallet_evm::Config>::GasWeightMapping::weight_to_gas(verify)
				.saturating_add(SIGNATURE_GAS_PER_BYTE * scheme.signature_len() as u64)
		}

		/// Gas a new PQ account's first transaction pays on top of [`Self::tx_extra_gas`]:
		/// [`SIGNATURE_GAS_PER_BYTE`] per public key byte, plus the storage gas of what the
		/// account stores ([`init_storage_bytes`] × `GasLimitStorageGrowthRatio`), the gas the
		/// precompile's key registration pays for its storage. Reads no storage.
		pub fn init_extra_gas(scheme: PqScheme) -> u64 {
			Self::key_gas(scheme).saturating_add(
				init_storage_bytes(scheme)
					.saturating_mul(<T as pallet_evm::Config>::GasLimitStorageGrowthRatio::get()),
			)
		}

		/// The extra intrinsic gas of a PQ Ethereum transaction: [`Self::tx_extra_gas`]; with
		/// an attached public key, also its bytes; and if that key initializes the account,
		/// [`Self::init_extra_gas`] in full.
		pub fn transaction_extra_gas(scheme: PqScheme, attached: bool, init: bool) -> u64 {
			let key = match (attached, init) {
				(_, true) => Self::init_extra_gas(scheme),
				(true, false) => Self::key_gas(scheme),
				(false, false) => 0,
			};
			Self::tx_extra_gas(scheme).saturating_add(key)
		}

		fn key_gas(scheme: PqScheme) -> u64 {
			SIGNATURE_GAS_PER_BYTE * scheme.public_key_len() as u64
		}

		/// The EVM config of a PQ transaction: `extra` ([`Self::transaction_extra_gas`]) is
		/// added to the intrinsic gas, so the gas limit checks and the receipt include it.
		pub fn evm_config(extra: u64) -> pallet_evm::EvmConfig {
			let mut config = <T as pallet_evm::Config>::config().clone();
			config.gas_transaction_call = config.gas_transaction_call.saturating_add(extra);
			config.gas_transaction_create = config.gas_transaction_create.saturating_add(extra);
			config
		}

		/// Checks a PQ transaction's block record and signature and returns its sender. The
		/// checks before the verify are cheap and cover a sender without an enabled Routine key
		/// (or, for a new PQ account, an attached key that is not its address's), a stale nonce,
		/// too little balance or too little gas, so such a transaction cannot make the node
		/// verify. Errors match `pallet_ethereum`'s: a bad signature is its `InvalidSignature`
		/// ("invalid sender"); a sender without such a key is `BadSigner`, as a blocked one is.
		pub fn check_transaction(
			transaction: &EIP1559Transaction,
			signature: &[u8],
			attached: Option<&PqPublicKey>,
		) -> Result<H160, TransactionValidityError> {
			let invalid_signature =
				InvalidTransaction::Custom(TransactionValidationError::InvalidSignature as u8);
			let (from, scheme) = eth::record_sender(transaction).ok_or(invalid_signature)?;
			if transaction.chain_id != <T as pallet_evm::Config>::ChainId::get() {
				return Err(InvalidTransaction::Custom(
					TransactionValidationError::InvalidChainId as u8,
				)
				.into());
			}
			let who = T::AccountId::from(from);
			let key = Self::signer_key(&who, scheme, attached)?;
			if key.role != KeyRole::Routine {
				return Err(InvalidTransaction::BadSigner.into());
			}
			if signature.len() != scheme.signature_len() {
				return Err(invalid_signature.into());
			}
			let (account, _) = pallet_evm::Pallet::<T>::account_basic(&from);
			if transaction.nonce < account.nonce {
				return Err(InvalidTransaction::Stale.into());
			}
			let cost = transaction
				.gas_limit
				.saturating_mul(transaction.max_fee_per_gas)
				.saturating_add(transaction.value);
			if account.balance < cost {
				return Err(InvalidTransaction::Payment.into());
			}
			// A lower bound only: validation then checks the exact intrinsic gas (data, access
			// list) with `evm_config`.
			let config = <T as pallet_evm::Config>::config();
			let base = match transaction.action {
				TransactionAction::Call(_) => config.gas_transaction_call,
				TransactionAction::Create => config.gas_transaction_create,
			};
			let extra = Self::transaction_extra_gas(scheme, attached.is_some(), key.init);
			if transaction.gas_limit < U256::from(base.saturating_add(extra)) {
				return Err(InvalidTransaction::Custom(
					TransactionValidationError::GasLimitTooLow as u8,
				)
				.into());
			}
			let msg = eth::signing_message(transaction, from, scheme, attached.map(|key| &key[..]));
			if !scheme.verify(&key.public, &msg, signature) {
				return Err(invalid_signature.into());
			}
			Ok(from)
		}

		/// Whether `signature` is by `signer`'s enabled Routine key of `scheme` over
		/// `MSG_DOMAIN ‖ hash`. False, not an error, for any failure. Weighs
		/// `verify_pq_signature`.
		pub fn verify_message(
			signer: &T::AccountId,
			hash: &[u8; 32],
			scheme: PqScheme,
			signature: &[u8],
		) -> bool {
			let routine = PqAccountOf::<T>::get(signer).and_then(|h| h.role_of(scheme)) ==
				Some(KeyRole::Routine);
			if !routine ||
				DisabledSchemes::<T>::get().contains(&scheme) ||
				signature.len() != scheme.signature_len()
			{
				return false;
			}
			let Some(public) = PqPublicKeyOf::<T>::get(signer, scheme) else { return false };
			let mut msg = eth::MSG_DOMAIN.to_vec();
			msg.extend_from_slice(hash);
			scheme.verify(&public, &msg, signature)
		}

		/// Whether `transaction` carries a PQ transaction's record signature. The runtime refuses
		/// such an Ethereum transaction, so a record with it is always a PQ transaction.
		pub fn is_pq_record(transaction: &TransactionV3) -> bool {
			eth::pq_sender(transaction).is_some()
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

/// The self-contained hooks of [`Call::transact`], as `pallet_ethereum` has for its `transact`.
/// The runtime's `SelfContainedCall` calls them; it adds its own checks (blocklist, call filter).
impl<T: Config + Send + Sync> Call<T>
where
	T::RuntimeCall: Dispatchable<Info = DispatchInfo, PostInfo = PostDispatchInfo>,
{
	pub fn is_self_contained(&self) -> bool {
		matches!(self, Call::transact { .. })
	}

	/// Prechecks and verifies the PQ signature; the sender on success.
	pub fn check_self_contained(&self) -> Option<Result<H160, TransactionValidityError>> {
		match self {
			Call::transact { transaction, signature, public } =>
				Some(Pallet::<T>::check_transaction(transaction, signature, public.as_ref())),
			_ => None,
		}
	}

	/// `pallet_ethereum`'s pool validation (tags, priority) with the PQ EVM config.
	pub fn validate_self_contained(
		&self,
		origin: &H160,
		dispatch_info: &DispatchInfoOf<T::RuntimeCall>,
		len: usize,
	) -> Option<TransactionValidity> {
		let (transaction, config) = self.record()?;
		Some(CheckWeight::<T>::do_validate(dispatch_info, len).and_then(|_| {
			pallet_ethereum::Pallet::<T>::validate_transaction_in_pool_with_config(
				*origin,
				&transaction,
				&config,
			)
		}))
	}

	/// `pallet_ethereum`'s block validation with the PQ EVM config.
	pub fn pre_dispatch_self_contained(
		&self,
		origin: &H160,
		dispatch_info: &DispatchInfoOf<T::RuntimeCall>,
		len: usize,
	) -> Option<Result<(), TransactionValidityError>> {
		let (transaction, config) = self.record()?;
		Some(
			CheckWeight::<T>::do_validate(dispatch_info, len)
				.and_then(|(_, next_len)| {
					CheckWeight::<T>::do_prepare(dispatch_info, len, next_len)
				})
				.and_then(|()| {
					pallet_ethereum::Pallet::<T>::validate_transaction_in_block_with_config(
						*origin,
						&transaction,
						&config,
					)
				}),
		)
	}

	/// The block record as an Ethereum transaction, for the RPC's pool and tracing views.
	pub fn ethereum_transaction(&self) -> Option<TransactionV3> {
		match self {
			Call::transact { transaction, .. } => Some(TransactionV3::EIP1559(transaction.clone())),
			_ => None,
		}
	}

	fn record(&self) -> Option<(TransactionV3, pallet_evm::EvmConfig)> {
		let Call::transact { transaction, public, .. } = self else { return None };
		// `check_self_contained` already refused a record without a PQ sender.
		let (from, scheme) =
			eth::record_sender(transaction).unwrap_or((H160::zero(), PqScheme::SlhDsaSha2_192s));
		let init = public.is_some() && !PqAccountOf::<T>::contains_key(T::AccountId::from(from));
		let extra = Pallet::<T>::transaction_extra_gas(scheme, public.is_some(), init);
		Some((TransactionV3::EIP1559(transaction.clone()), Pallet::<T>::evm_config(extra)))
	}
}

sp_api::decl_runtime_apis! {
	/// PQ transactions sent through `eth_sendRawTransaction`.
	pub trait PqAccountApi {
		/// The extrinsic to submit for an envelope ([`eth`]) and its transaction hash, or
		/// `None` if the envelope is malformed.
		fn convert_pq_transaction(envelope: Vec<u8>) -> Option<(<Block as sp_runtime::traits::Block>::Extrinsic, H256)>;
	}
}

/// How many of `schemes` are SLH-DSA. The weight functions take this count: one SLH-DSA verify
/// costs several ML-DSA verifies, so a fixed worst case would overcharge ML-DSA users.
pub fn slh_count(schemes: impl IntoIterator<Item = PqScheme>) -> u32 {
	schemes.into_iter().filter(|s| *s == PqScheme::SlhDsaSha2_192s).count() as u32
}

/// The key that signs a PQ transaction: see [`Pallet::signer_key`].
pub struct SignerKey {
	pub public: PqPublicKey,
	pub role: KeyRole,
	/// The transaction initializes the account with `public`.
	pub init: bool,
}

/// Address of an account that starts with a PQ key: the last 20 bytes of
/// `keccak256(ADDRESS_DOMAIN ‖ scheme id ‖ public_key)`. The domain keeps it apart from
/// Ethereum's `keccak256(public_key)` and contract addresses. Frozen: wallets derive it offline.
pub fn pq_address(scheme: PqScheme, public: &[u8]) -> H160 {
	let mut preimage = ADDRESS_DOMAIN.to_vec();
	preimage.push(scheme.using_encoded(|id| id[0]));
	preimage.extend_from_slice(public);
	H160::from_slice(&sp_io::hashing::keccak_256(&preimage)[12..])
}

/// The header of a new PQ account (see [`Pallet::init_account`]).
fn init_header(scheme: PqScheme) -> PqAccountInfo {
	PqAccountInfo {
		keys: BoundedVec::truncate_from(alloc::vec![(scheme, KeyRole::Routine)]),
		ecdsa_disabled: true,
		..Default::default()
	}
}

/// Bytes a new PQ account stores: its header and its key of `scheme`.
pub fn init_storage_bytes(scheme: PqScheme) -> u64 {
	(init_header(scheme).encoded_size() + encoded_public_key_size(scheme)) as u64
}

/// Encoded size of a stored public key of `scheme` (compact length prefix + bytes).
fn encoded_public_key_size(scheme: PqScheme) -> usize {
	let len = scheme.public_key_len();
	parity_scale_codec::Compact(len as u32).encoded_size() + len
}
