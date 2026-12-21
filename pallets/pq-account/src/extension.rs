//! [`VerifyPqSignature`]: authorizes a general (extrinsic v5) transaction with a PQ key.

use crate::{
	init_storage_bytes, slh_count, Call, Config, Pallet, PqAccountOf, PqPublicKey, PqScheme,
	PqSignature, WeightInfo,
};
use frame_support::{
	pallet_prelude::{TransactionSource, Weight},
	traits::{Get, IsSubType, OriginTrait},
};
use parity_scale_codec::{Decode, DecodeWithMemTracking, Encode};
use scale_info::TypeInfo;
use sp_io::hashing::blake2_256;
use sp_runtime::{
	traits::{
		AsTransactionAuthorizedOrigin, DispatchInfoOf, DispatchOriginOf, Dispatchable, Implication,
		PostDispatchInfoOf, TransactionExtension, ValidateResult,
	},
	transaction_validity::{InvalidTransaction, TransactionValidityError, ValidTransaction},
	DispatchResult,
};

/// First extension of the PQ transaction pipeline (extension version 1). It verifies
/// `signature`, by `account`'s key of `scheme`, over [`Pallet::tx_message`] and makes `account`
/// the signed origin, so the rest of the pipeline (nonce, fee, weight) runs as for an ECDSA
/// transaction.
///
/// A new PQ account's first transactions also carry its key in `public`. The one that
/// initializes the account takes the storage charge and stores the key in `post_dispatch`, so the
/// key stays even if the call fails. That is after the fee, tip included, and the call: the pool
/// checks only that the account holds more than the storage charge, so an account that cannot pay
/// it then is not initialized, but its transaction stays valid and pays its fee. See
/// [`Pallet::signer_key`].
///
/// It must be the pipeline's first extension: the signed implication covers only the extensions
/// after it, which carry the genesis hash, spec version, era, nonce and tip.
#[derive(Encode, Decode, DecodeWithMemTracking, Clone, Eq, PartialEq, TypeInfo)]
#[scale_info(skip_type_params(T))]
pub struct VerifyPqSignature<T: Config + Send + Sync> {
	pub account: T::AccountId,
	pub scheme: PqScheme,
	pub signature: PqSignature,
	/// The account's public key of `scheme`, carried until the account is initialized.
	pub public: Option<PqPublicKey>,
}

impl<T: Config + Send + Sync> VerifyPqSignature<T> {
	pub fn new(
		account: T::AccountId,
		scheme: PqScheme,
		signature: PqSignature,
		public: Option<PqPublicKey>,
	) -> Self {
		Self { account, scheme, signature, public }
	}
}

impl<T: Config + Send + Sync> core::fmt::Debug for VerifyPqSignature<T> {
	#[cfg(feature = "std")]
	fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
		write!(f, "VerifyPqSignature({:?}, {:?})", self.account, self.scheme)
	}

	#[cfg(not(feature = "std"))]
	fn fmt(&self, _: &mut core::fmt::Formatter) -> core::fmt::Result {
		Ok(())
	}
}

impl<T> TransactionExtension<<T as frame_system::Config>::RuntimeCall> for VerifyPqSignature<T>
where
	T: Config + Send + Sync,
	<T as frame_system::Config>::RuntimeCall: IsSubType<Call<T>>,
	<<T as frame_system::Config>::RuntimeCall as Dispatchable>::RuntimeOrigin:
		AsTransactionAuthorizedOrigin,
{
	const IDENTIFIER: &'static str = "VerifyPqSignature";
	type Implicit = ();
	/// Whether the transaction initializes the account.
	type Val = bool;
	/// The account to initialize after the call, with its key.
	type Pre = Option<(T::AccountId, PqScheme, PqPublicKey)>;

	fn weight(&self, _call: &<T as frame_system::Config>::RuntimeCall) -> Weight {
		let verify = <T as Config>::WeightInfo::verify_pq_signature(slh_count([self.scheme]));
		if self.public.is_none() {
			return verify;
		}
		// An attached key may initialize the account: the code read (EIP-3607), the header read
		// after the call, the header and key writes, and the storage charge.
		verify
			.saturating_add(<T as Config>::WeightInfo::charge_storage())
			.saturating_add(<T as frame_system::Config>::DbWeight::get().reads_writes(2, 2))
	}

	fn validate(
		&self,
		mut origin: <<T as frame_system::Config>::RuntimeCall as Dispatchable>::RuntimeOrigin,
		call: &<T as frame_system::Config>::RuntimeCall,
		_info: &DispatchInfoOf<<T as frame_system::Config>::RuntimeCall>,
		_len: usize,
		_: (),
		inherited_implication: &impl Implication,
		_source: TransactionSource,
	) -> ValidateResult<bool, <T as frame_system::Config>::RuntimeCall> {
		if origin.is_transaction_authorized() {
			return Err(InvalidTransaction::BadSigner.into());
		}
		let manages_keys = matches!(
			call.is_sub_type(),
			Some(Call::set_pq_key { .. } | Call::remove_pq_key { .. })
		);
		let init = Pallet::<T>::authorize_tx(
			&self.account,
			self.scheme,
			&self.signature,
			self.public.as_ref(),
			&inherited_implication.using_encoded(blake2_256),
			manages_keys,
		)?;
		origin.set_caller_from_signed(self.account.clone());
		Ok((ValidTransaction::default(), init, origin))
	}

	fn prepare(
		self,
		init: bool,
		_origin: &DispatchOriginOf<<T as frame_system::Config>::RuntimeCall>,
		_call: &<T as frame_system::Config>::RuntimeCall,
		_info: &DispatchInfoOf<<T as frame_system::Config>::RuntimeCall>,
		_len: usize,
	) -> Result<Self::Pre, TransactionValidityError> {
		Ok(self.public.filter(|_| init).map(|public| (self.account, self.scheme, public)))
	}

	fn post_dispatch_details(
		pre: Self::Pre,
		_info: &DispatchInfoOf<<T as frame_system::Config>::RuntimeCall>,
		_post_info: &PostDispatchInfoOf<<T as frame_system::Config>::RuntimeCall>,
		_len: usize,
		_result: &DispatchResult,
	) -> Result<Weight, TransactionValidityError> {
		let Some((who, scheme, public)) = pre else { return Ok(Weight::zero()) };
		// Never an error: that would drop the transaction, fee included. The call may have
		// registered keys itself.
		if !PqAccountOf::<T>::contains_key(&who) &&
			Pallet::<T>::charge_storage(&who, init_storage_bytes(scheme)).is_ok()
		{
			Pallet::<T>::init_account(&who, scheme, public);
		}
		Ok(Weight::zero())
	}
}
