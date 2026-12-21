#![cfg_attr(not(feature = "std"), no_std)]

//! EVM precompile for `pallet-pq-account` (address 0x0A00).
//!
//! Same rules as the pallet's extrinsics; see that crate. Differences:
//! - Key changes are EOA only (`msg.sender == tx.origin`): a contract cannot hold PQ keys. The
//!   views, `txExtraGas` and `verify` included, are open to contracts.
//! - Storage is paid as EVM storage gas (Frontier charges max(normal, PoV, storage) gas), so this
//!   calls the pallet's `do_*` functions, which skip the native storage charge.
//! - `scheme` / `role` are `uint8`: 1 = ML-DSA-65, 2 = SLH-DSA-SHA2-192s; 0 = Routine, 1 =
//!   Recovery.

extern crate alloc;

// The ABI `uint8 scheme` / `uint8 role` are the enums' one-byte SCALE encodings.
use frame_support::{
	dispatch::{GetDispatchInfo, PostDispatchInfo},
	pallet_prelude::{Decode, Encode},
};
use pallet_evm::{AddressMapping, GasWeightMapping};
use pallet_pq_account::{
	slh_count, KeyRole, NewPqKey, Pallet as PqAccount, PqAccountInfo, PqAccountOf, PqPublicKeyOf,
	PqScheme, WeightInfo, MAX_PQ_KEYS, MAX_PQ_PUBLIC_KEY_LEN, MAX_PQ_SIGNATURE_LEN,
};
use precompile_utils::prelude::*;
use sp_core::{ConstU32, MaxEncodedLen, H256};
use sp_runtime::{traits::Dispatchable, DispatchError};
use sp_std::{marker::PhantomData, vec::Vec};

type PublicKeyBytes = BoundedBytes<ConstU32<MAX_PQ_PUBLIC_KEY_LEN>>;
type SignatureBytes = BoundedBytes<ConstU32<MAX_PQ_SIGNATURE_LEN>>;
/// `(uint8 scheme, uint8 role, bytes publicKey, bytes popSig)`
type KeyInput = (u8, u8, PublicKeyBytes, SignatureBytes);

pub struct PqAccountPrecompile<Runtime>(PhantomData<Runtime>);

#[precompile_utils::precompile]
impl<Runtime> PqAccountPrecompile<Runtime>
where
	Runtime: pallet_pq_account::Config + pallet_evm::Config,
	Runtime::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	<Runtime as pallet_evm::Config>::AddressMapping: AddressMapping<Runtime::AccountId>,
{
	/// First registration (Legacy account → Hybrid), authorized by the transaction's ECDSA
	/// signature.
	#[precompile::public("registerKeys((uint8,uint8,bytes,bytes)[])")]
	fn register_keys(
		handle: &mut impl PrecompileHandle,
		keys: BoundedVec<KeyInput, ConstU32<MAX_PQ_KEYS>>,
	) -> EvmResult {
		let who = Self::eoa_caller(handle)?;
		let keys = Vec::from(keys)
			.into_iter()
			.map(|(scheme, role, public, pop_sig)| Self::new_key(scheme, role, public, pop_sig))
			.collect::<EvmResult<Vec<_>>>()?;
		let weight = PqAccount::<Runtime>::register_weight(&keys);
		Self::execute(handle, weight, || PqAccount::<Runtime>::do_register_pq_keys(&who, keys))
	}

	/// Adds a key or replaces the key of the same scheme. `authSig` is by the account's
	/// `authScheme` key over `auth_message` (see the pallet).
	#[precompile::public("setKey(uint8,uint8,bytes,bytes,uint8,bytes)")]
	fn set_key(
		handle: &mut impl PrecompileHandle,
		scheme: u8,
		role: u8,
		public_key: PublicKeyBytes,
		pop_sig: SignatureBytes,
		auth_scheme: u8,
		auth_sig: SignatureBytes,
	) -> EvmResult {
		let who = Self::eoa_caller(handle)?;
		let new = Self::new_key(scheme, role, public_key, pop_sig)?;
		let auth_scheme = Self::scheme(auth_scheme)?;
		let weight = <Runtime as pallet_pq_account::Config>::WeightInfo::set_pq_key(slh_count([
			new.scheme,
			auth_scheme,
		]));
		Self::execute(handle, weight, || {
			PqAccount::<Runtime>::do_set_pq_key(&who, new, auth_scheme, auth_sig.as_bytes())
		})
	}

	#[precompile::public("removeKey(uint8,uint8,bytes)")]
	fn remove_key(
		handle: &mut impl PrecompileHandle,
		scheme: u8,
		auth_scheme: u8,
		auth_sig: SignatureBytes,
	) -> EvmResult {
		let who = Self::eoa_caller(handle)?;
		let scheme = Self::scheme(scheme)?;
		let auth_scheme = Self::scheme(auth_scheme)?;
		let weight =
			<Runtime as pallet_pq_account::Config>::WeightInfo::remove_pq_key(slh_count([
				auth_scheme,
			]));
		Self::execute(handle, weight, || {
			PqAccount::<Runtime>::do_remove_pq_key(&who, scheme, auth_scheme, auth_sig.as_bytes())
				.map(|()| 0)
		})
	}

	/// The account's keys as parallel `schemes` / `roles` arrays (empty for a Legacy account),
	/// whether ECDSA is disabled, and the key-change nonce `auth_sig` must sign.
	#[precompile::public("getAccount(address)")]
	#[precompile::view]
	fn get_account(
		handle: &mut impl PrecompileHandle,
		account: Address,
	) -> EvmResult<(Vec<u8>, Vec<u8>, bool, u32)> {
		// Blake2_128Concat key: 16-byte hash + 20-byte account.
		handle.record_db_read::<Runtime>(36 + PqAccountInfo::max_encoded_len())?;
		let who = <Runtime::AddressMapping as AddressMapping<Runtime::AccountId>>::into_account_id(
			account.into(),
		);
		let header = PqAccountOf::<Runtime>::get(&who).unwrap_or_default();
		let (schemes, roles) =
			header.keys.iter().map(|(s, r)| (s.encode()[0], r.encode()[0])).unzip();
		Ok((schemes, roles, header.ecdsa_disabled, header.nonce))
	}

	/// The account's public key of `scheme`, or empty bytes if it has none.
	#[precompile::public("getKey(address,uint8)")]
	#[precompile::view]
	fn get_key(
		handle: &mut impl PrecompileHandle,
		account: Address,
		scheme: u8,
	) -> EvmResult<UnboundedBytes> {
		// Blake2_128Concat + Twox64Concat keys: 36 + 9 bytes, then the compact length.
		handle.record_db_read::<Runtime>(45 + 3 + MAX_PQ_PUBLIC_KEY_LEN as usize)?;
		let scheme = Self::scheme(scheme)?;
		let who = <Runtime::AddressMapping as AddressMapping<Runtime::AccountId>>::into_account_id(
			account.into(),
		);
		Ok(PqPublicKeyOf::<Runtime>::get(&who, scheme)
			.unwrap_or_default()
			.into_inner()
			.into())
	}

	/// Gas a PQ transaction of `scheme` pays on top of an Ethereum transaction's intrinsic gas,
	/// the same value the chain charges. Add it to `eth_estimateGas`'s estimate.
	#[precompile::public("txExtraGas(uint8)")]
	#[precompile::view]
	fn tx_extra_gas(_handle: &mut impl PrecompileHandle, scheme: u8) -> EvmResult<u64> {
		Ok(PqAccount::<Runtime>::tx_extra_gas(Self::scheme(scheme)?))
	}

	/// Gas a new PQ account's first transaction pays on top of `txExtraGas`: its public key's
	/// bytes and the storage gas of what it stores, the same value the chain charges.
	#[precompile::public("initExtraGas(uint8)")]
	#[precompile::view]
	fn init_extra_gas(_handle: &mut impl PrecompileHandle, scheme: u8) -> EvmResult<u64> {
		Ok(PqAccount::<Runtime>::init_extra_gas(Self::scheme(scheme)?))
	}

	/// Whether `signature` is by `signer`'s enabled Routine key of `scheme` over
	/// `"bifrost/pq-account/msg/v1" ‖ hash`. False if it is not; an unknown scheme is false
	/// without the verify's gas. Reverts only when the input does not decode, a signature over
	/// `MAX_PQ_SIGNATURE_LEN` included. Neither scheme can recover a public key from a
	/// signature, so there is no `ecrecover` counterpart: the signer is an input.
	#[precompile::public("verify(address,bytes32,uint8,bytes)")]
	#[precompile::view]
	fn verify(
		handle: &mut impl PrecompileHandle,
		signer: Address,
		hash: H256,
		scheme: u8,
		signature: SignatureBytes,
	) -> EvmResult<bool> {
		let Ok(scheme) = PqScheme::decode(&mut &[scheme][..]) else { return Ok(false) };
		let weight =
			<Runtime as pallet_pq_account::Config>::WeightInfo::verify_pq_signature(slh_count([
				scheme,
			]));
		RuntimeHelper::<Runtime>::record_external_cost(handle, weight, 0)?;
		handle.record_cost(Runtime::GasWeightMapping::weight_to_gas(weight))?;
		let who = <Runtime::AddressMapping as AddressMapping<Runtime::AccountId>>::into_account_id(
			signer.into(),
		);
		Ok(PqAccount::<Runtime>::verify_message(&who, &hash.0, scheme, signature.as_bytes()))
	}
}

impl<Runtime> PqAccountPrecompile<Runtime>
where
	Runtime: pallet_pq_account::Config + pallet_evm::Config,
	Runtime::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	<Runtime as pallet_evm::Config>::AddressMapping: AddressMapping<Runtime::AccountId>,
{
	fn eoa_caller(handle: &mut impl PrecompileHandle) -> EvmResult<Runtime::AccountId> {
		let caller = handle.context().caller;
		if caller != handle.origin() {
			return Err(revert("PqAccount: callable by EOA only"));
		}
		Ok(<Runtime::AddressMapping as AddressMapping<Runtime::AccountId>>::into_account_id(caller))
	}

	/// Checks the gas for `weight`, runs `op`, then records its storage growth and the gas.
	/// A failure reverts the EVM call, which rolls back `op`'s storage writes.
	fn execute(
		handle: &mut impl PrecompileHandle,
		weight: frame_support::weights::Weight,
		op: impl FnOnce() -> Result<u64, DispatchError>,
	) -> EvmResult {
		RuntimeHelper::<Runtime>::record_external_cost(handle, weight, 0)?;
		let growth = op().map_err(|e| revert(alloc::format!("PqAccount: {e:?}")))?;
		handle.record_external_cost(None, None, Some(growth))?;
		handle.record_cost(Runtime::GasWeightMapping::weight_to_gas(weight))?;
		Ok(())
	}

	fn scheme(value: u8) -> EvmResult<PqScheme> {
		PqScheme::decode(&mut &[value][..]).map_err(|_| revert("PqAccount: unknown scheme"))
	}

	fn new_key(
		scheme: u8,
		role: u8,
		public: PublicKeyBytes,
		pop_sig: SignatureBytes,
	) -> EvmResult<NewPqKey> {
		let public: Vec<u8> = public.into();
		let pop_sig: Vec<u8> = pop_sig.into();
		Ok(NewPqKey {
			scheme: Self::scheme(scheme)?,
			role: KeyRole::decode(&mut &[role][..])
				.map_err(|_| revert("PqAccount: unknown role"))?,
			// Lengths are already bounded by the ABI types.
			public: public.try_into().map_err(|_| revert("PqAccount: public key too long"))?,
			pop_sig: pop_sig.try_into().map_err(|_| revert("PqAccount: signature too long"))?,
		})
	}
}
