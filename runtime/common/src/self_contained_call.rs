/// `impl_self_contained_call!{}` makes `pallet_ethereum::Call::transact` self-contained.
/// `impl_self_contained_call!{ pq_transaction: PqTransaction }` also makes
/// `pallet_pq_transaction`'s `transact` self-contained (PQ transactions sent through
/// `eth_sendRawTransaction`), with the same blocklist and call-filter checks, and refuses an
/// Ethereum transaction that carries a PQ transaction's record signature.
#[macro_export]
macro_rules! impl_self_contained_call {
	{ $(pq_transaction: $pq:ident)? } => {
		// Some kind of ethereum transaction wrapper over FRAME
		// Dispatch every ethereum call by the self contained logic
		// Otherwise dispatch the general FRAME logic
		impl fp_self_contained::SelfContainedCall for RuntimeCall {
			type SignedInfo = H160;

			fn is_self_contained(&self) -> bool {
				match self {
					RuntimeCall::Ethereum(call) => call.is_self_contained(),
					$(RuntimeCall::$pq(call) => call.is_self_contained(),)?
					_ => false,
				}
			}

			fn check_self_contained(&self) -> Option<Result<Self::SignedInfo, TransactionValidityError>> {
                match self {
                    RuntimeCall::Ethereum(call) => {
                        $(
                        // Only a PQ transaction's record carries this signature, so the
                        // record's sender is always its PQ signer.
                        if let pallet_ethereum::Call::transact { transaction } = call {
                            if $pq::is_pq_record(transaction) {
                                return Some(Err(TransactionValidityError::Invalid(
                                    sp_runtime::transaction_validity::InvalidTransaction::BadSigner,
                                )));
                            }
                        }
                        )?
                        match call.check_self_contained()? {
                            Ok(signer) => {
                                let signer_account: AccountId = signer.into();
                                if pallet_bfc_utility::Pallet::<Runtime>::is_blocked_account(&signer_account) {
                                    return Some(Err(TransactionValidityError::Invalid(
                                        sp_runtime::transaction_validity::InvalidTransaction::BadSigner,
                                    )));
                                }
                                Some(Ok(signer))
                            },
                            Err(error) => {
                                Some(Err(error))
                            }
                        }
                    },
                    $(
                    RuntimeCall::$pq(call) => {
                        match call.check_self_contained()? {
                            Ok(signer) => {
                                let signer_account: AccountId = signer.into();
                                if pallet_bfc_utility::Pallet::<Runtime>::is_blocked_account(&signer_account) {
                                    return Some(Err(TransactionValidityError::Invalid(
                                        sp_runtime::transaction_validity::InvalidTransaction::BadSigner,
                                    )));
                                }
                                Some(Ok(signer))
                            },
                            Err(error) => Some(Err(error)),
                        }
                    },
                    )?
                    _ => None,
                }
            }

			fn validate_self_contained(
				&self,
				info: &Self::SignedInfo,
				dispatch_info: &DispatchInfoOf<RuntimeCall>,
				len: usize,
			) -> Option<TransactionValidity> {
				match self {
					RuntimeCall::Ethereum(call) => {
						// Fee and nonce are only taken inside the EVM, which a call filtered at
						// dispatch (safe mode, tx pause) never reaches: refuse it here instead.
						if !<<Runtime as frame_system::Config>::BaseCallFilter as frame_support::traits::Contains<RuntimeCall>>::contains(self) {
							return Some(Err(sp_runtime::transaction_validity::InvalidTransaction::Call.into()));
						}
						call.validate_self_contained(info, dispatch_info, len)
					},
					$(
					RuntimeCall::$pq(call) => {
						if !<<Runtime as frame_system::Config>::BaseCallFilter as frame_support::traits::Contains<RuntimeCall>>::contains(self) {
							return Some(Err(sp_runtime::transaction_validity::InvalidTransaction::Call.into()));
						}
						call.validate_self_contained(info, dispatch_info, len)
					},
					)?
					_ => None,
				}
			}

			fn pre_dispatch_self_contained(
				&self,
				info: &Self::SignedInfo,
				dispatch_info: &DispatchInfoOf<RuntimeCall>,
				len: usize,
			) -> Option<Result<(), TransactionValidityError>> {
				match self {
					RuntimeCall::Ethereum(call) => {
						// Fee and nonce are only taken inside the EVM, which a call filtered at
						// dispatch (safe mode, tx pause) never reaches: refuse it here instead.
						if !<<Runtime as frame_system::Config>::BaseCallFilter as frame_support::traits::Contains<RuntimeCall>>::contains(self) {
							return Some(Err(sp_runtime::transaction_validity::InvalidTransaction::Call.into()));
						}
						call.pre_dispatch_self_contained(info, dispatch_info, len)
					},
					$(
					RuntimeCall::$pq(call) => {
						if !<<Runtime as frame_system::Config>::BaseCallFilter as frame_support::traits::Contains<RuntimeCall>>::contains(self) {
							return Some(Err(sp_runtime::transaction_validity::InvalidTransaction::Call.into()));
						}
						call.pre_dispatch_self_contained(info, dispatch_info, len)
					},
					)?
					_ => None,
				}
			}

			fn apply_self_contained(
				self,
				info: Self::SignedInfo,
			) -> Option<sp_runtime::DispatchResultWithInfo<PostDispatchInfoOf<Self>>> {
				match self {
					call @ RuntimeCall::Ethereum(pallet_ethereum::Call::transact { .. }) => Some(
						call.dispatch(RuntimeOrigin::from(pallet_ethereum::RawOrigin::EthereumTransaction(info))),
					),
					$(
					RuntimeCall::$pq(call) if call.is_self_contained() => Some(
						RuntimeCall::$pq(call).dispatch(RuntimeOrigin::from(pallet_ethereum::RawOrigin::EthereumTransaction(info))),
					),
					)?
					_ => None,
				}
			}
		}
	};
}
