//! [`VerifyPqSignature`]: authorizes a general (extrinsic v5) transaction with a PQ key.

use crate::{slh_count, Call, Config, Pallet, PqScheme, PqSignature, WeightInfo};
use frame_support::{
	pallet_prelude::{TransactionSource, Weight},
	traits::{IsSubType, OriginTrait},
};
use parity_scale_codec::{Decode, DecodeWithMemTracking, Encode};
use scale_info::TypeInfo;
use sp_io::hashing::blake2_256;
use sp_runtime::{
	impl_tx_ext_default,
	traits::{
		AsTransactionAuthorizedOrigin, DispatchInfoOf, Dispatchable, Implication,
		TransactionExtension, ValidateResult,
	},
	transaction_validity::{InvalidTransaction, ValidTransaction},
};

/// First extension of the PQ transaction pipeline (extension version 1). It verifies
/// `signature`, by `account`'s key of `scheme`, over [`Pallet::tx_message`] and makes `account`
/// the signed origin, so the rest of the pipeline (nonce, fee, weight) runs as for an ECDSA
/// transaction.
///
/// It must be the pipeline's first extension: the signed implication covers only the extensions
/// after it, which carry the genesis hash, spec version, era, nonce and tip.
#[derive(Encode, Decode, DecodeWithMemTracking, Clone, Eq, PartialEq, TypeInfo)]
#[scale_info(skip_type_params(T))]
pub struct VerifyPqSignature<T: Config + Send + Sync> {
	pub account: T::AccountId,
	pub scheme: PqScheme,
	pub signature: PqSignature,
}

impl<T: Config + Send + Sync> VerifyPqSignature<T> {
	pub fn new(account: T::AccountId, scheme: PqScheme, signature: PqSignature) -> Self {
		Self { account, scheme, signature }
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
	type Val = ();
	type Pre = ();

	fn weight(&self, _call: &<T as frame_system::Config>::RuntimeCall) -> Weight {
		<T as Config>::WeightInfo::verify_pq_signature(slh_count([self.scheme]))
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
	) -> ValidateResult<(), <T as frame_system::Config>::RuntimeCall> {
		if origin.is_transaction_authorized() {
			return Err(InvalidTransaction::BadSigner.into());
		}
		let manages_keys = matches!(
			call.is_sub_type(),
			Some(Call::set_pq_key { .. } | Call::remove_pq_key { .. })
		);
		Pallet::<T>::authorize_tx(
			&self.account,
			self.scheme,
			&self.signature,
			&inherited_implication.using_encoded(blake2_256),
			manages_keys,
		)?;
		origin.set_caller_from_signed(self.account.clone());
		Ok((ValidTransaction::default(), (), origin))
	}

	impl_tx_ext_default!(<T as frame_system::Config>::RuntimeCall; prepare);
}
