use crate::{
	mock::*, AuthAction, DisabledSchemes, Error, Event, KeyRole, NewPqKey, PqAccountOf,
	PqPublicKeyOf, PqScheme, WeightInfo, AUTH_DOMAIN, POP_DOMAIN,
};
use frame_support::{
	assert_noop, assert_ok,
	dispatch::{DispatchResult, DispatchResultWithPostInfo},
};
use sp_core::H256;
use sp_runtime::{DispatchError, TokenError};

use KeyRole::{Recovery, Routine};
use PqScheme::{MlDsa65, SlhDsaSha2_192s};

fn new_key(who: AccountId, key: &TestKey, role: KeyRole) -> NewPqKey {
	NewPqKey {
		scheme: key.scheme(),
		role,
		public: key.public().try_into().unwrap(),
		pop_sig: key.sign(&PqAccount::pop_message(&who)).try_into().unwrap(),
	}
}

/// A key whose PoP is never checked because an earlier rule rejects the call first.
fn unsigned_key(key: &TestKey, role: KeyRole) -> NewPqKey {
	NewPqKey {
		scheme: key.scheme(),
		role,
		public: key.public().try_into().unwrap(),
		pop_sig: vec![0u8; key.scheme().signature_len()].try_into().unwrap(),
	}
}

fn register(who: AccountId, keys: Vec<NewPqKey>) -> DispatchResult {
	PqAccount::register_pq_keys(RuntimeOrigin::signed(who), keys.try_into().unwrap())
}

fn nonce(who: AccountId) -> u32 {
	PqAccountOf::<Test>::get(who).map_or(0, |a| a.nonce)
}

fn set_key_auth_sig(who: AccountId, new: &NewPqKey, auth: &TestKey) -> Vec<u8> {
	let action = AuthAction::Set {
		scheme: new.scheme,
		role: new.role,
		public_hash: H256(sp_io::hashing::keccak_256(&new.public)),
	};
	auth.sign(&PqAccount::auth_message(&who, nonce(who), &action))
}

fn set_key_with(
	who: AccountId,
	new: NewPqKey,
	auth_scheme: PqScheme,
	auth_sig: Vec<u8>,
) -> DispatchResultWithPostInfo {
	PqAccount::set_pq_key(
		RuntimeOrigin::signed(who),
		new.scheme,
		new.role,
		new.public,
		new.pop_sig,
		auth_scheme,
		auth_sig.try_into().unwrap(),
	)
}

fn set_key(who: AccountId, new: NewPqKey, auth: &TestKey) -> DispatchResultWithPostInfo {
	let sig = set_key_auth_sig(who, &new, auth);
	set_key_with(who, new, auth.scheme(), sig)
}

/// `set_pq_key` with a correctly sized but unsigned `auth_sig`, for rules checked before it.
fn set_key_unsigned(
	who: AccountId,
	new: NewPqKey,
	auth_scheme: PqScheme,
) -> DispatchResultWithPostInfo {
	set_key_with(who, new, auth_scheme, vec![0u8; auth_scheme.signature_len()])
}

fn remove_key(who: AccountId, scheme: PqScheme, auth: &TestKey) -> DispatchResult {
	let msg = PqAccount::auth_message(&who, nonce(who), &AuthAction::Remove { scheme });
	PqAccount::remove_pq_key(
		RuntimeOrigin::signed(who),
		scheme,
		auth.scheme(),
		auth.sign(&msg).try_into().unwrap(),
	)
}

fn remove_key_unsigned(who: AccountId, scheme: PqScheme, auth_scheme: PqScheme) -> DispatchResult {
	PqAccount::remove_pq_key(
		RuntimeOrigin::signed(who),
		scheme,
		auth_scheme,
		vec![0u8; auth_scheme.signature_len()].try_into().unwrap(),
	)
}

#[test]
fn registers_one_routine_key_and_charges_storage() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine)]);
		assert_eq!(account.nonce, 0);
		assert!(!account.ecdsa_disabled);
		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), k.public());
		System::assert_has_event(
			Event::PqKeySet { account: ALICE, scheme: MlDsa65, role: Routine }.into(),
		);

		// 9-byte header + 2-byte length prefix + 1,952-byte key.
		let charge = 1_963 * FEE_PER_BYTE;
		assert_eq!(Balances::free_balance(ALICE), 1_000_000 - charge);
		assert_eq!(Balances::free_balance(TREASURY), 1 + charge);
	});
}

#[test]
fn registers_routine_and_recovery_keys_together() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		assert_ok!(register(
			ALICE,
			vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
		));

		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine), (SlhDsaSha2_192s, Recovery)]);
		assert_eq!(
			PqPublicKeyOf::<Test>::get(ALICE, SlhDsaSha2_192s).unwrap().to_vec(),
			slh.public()
		);
		// 11-byte header + (2 + 1,952) + (1 + 48).
		assert_eq!(Balances::free_balance(ALICE), 1_000_000 - 2_014 * FEE_PER_BYTE);
	});
}

#[test]
fn register_rejects_bad_input() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));

		assert_noop!(register(ALICE, vec![]), Error::<Test>::NoKeys);
		assert_noop!(
			register(ALICE, vec![unsigned_key(&slh, Recovery)]),
			Error::<Test>::NoRoutineKey
		);
		assert_noop!(
			register(
				ALICE,
				vec![unsigned_key(&ml, Routine), unsigned_key(&TestKey::ml(2), Recovery)]
			),
			Error::<Test>::DuplicateScheme
		);

		let mut short_key = unsigned_key(&ml, Routine);
		short_key.public.pop();
		assert_noop!(register(ALICE, vec![short_key]), Error::<Test>::BadPublicKeyLength);

		let mut short_sig = unsigned_key(&ml, Routine);
		short_sig.pop_sig.pop();
		assert_noop!(register(ALICE, vec![short_sig]), Error::<Test>::BadSignatureLength);

		// A PoP made for another account does not carry over.
		assert_noop!(
			register(ALICE, vec![new_key(BOB, &ml, Routine)]),
			Error::<Test>::InvalidProofOfPossession
		);

		assert_ok!(register(ALICE, vec![new_key(ALICE, &ml, Routine)]));
		assert_noop!(
			register(ALICE, vec![new_key(ALICE, &ml, Routine)]),
			Error::<Test>::AlreadyRegistered
		);
	});
}

#[test]
fn register_needs_balance_for_the_storage_charge() {
	new_test_ext().execute_with(|| {
		let poor = AccountId20([3; 20]);
		let _ = Balances::force_set_balance(RuntimeOrigin::root(), poor, 100);
		let k = TestKey::ml(1);
		assert_noop!(
			register(poor, vec![new_key(poor, &k, Routine)]),
			DispatchError::Token(TokenError::FundsUnavailable)
		);
	});
}

#[test]
fn routine_key_replaces_itself_and_auth_sig_cannot_be_replayed() {
	new_test_ext().execute_with(|| {
		let (old, new) = (TestKey::ml(1), TestKey::ml(2));
		assert_ok!(register(ALICE, vec![new_key(ALICE, &old, Routine)]));
		let balance = Balances::free_balance(ALICE);

		let replacement = new_key(ALICE, &new, Routine);
		let sig = set_key_auth_sig(ALICE, &replacement, &old);
		let info = set_key_with(ALICE, replacement.clone(), MlDsa65, sig.clone()).unwrap();
		// Nothing charged, so the charge's weight is refunded.
		assert_eq!(info.actual_weight, Some(<() as WeightInfo>::set_pq_key(0)));

		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), new.public());
		assert_eq!(nonce(ALICE), 1);
		// Same size: no storage charge.
		assert_eq!(Balances::free_balance(ALICE), balance);

		// The nonce moved on and the old key is gone: the same approval no longer verifies.
		assert_noop!(
			set_key_with(ALICE, replacement, MlDsa65, sig),
			Error::<Test>::InvalidAuthSignature
		);
	});
}

#[test]
fn auth_sig_is_bound_to_the_action() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		// Approval for one new key, submitted with another.
		let approved = new_key(ALICE, &TestKey::ml(2), Routine);
		let sig = set_key_auth_sig(ALICE, &approved, &k);
		assert_noop!(
			set_key_with(ALICE, new_key(ALICE, &TestKey::ml(3), Routine), MlDsa65, sig),
			Error::<Test>::InvalidAuthSignature
		);
		assert_noop!(
			set_key_unsigned(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), SlhDsaSha2_192s),
			Error::<Test>::AuthKeyNotRegistered
		);
	});
}

#[test]
fn recovery_key_rules() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		assert_ok!(register(ALICE, vec![new_key(ALICE, &ml, Routine)]));

		// With no Recovery key yet, a Routine key may add one.
		assert_ok!(set_key(ALICE, new_key(ALICE, &slh, Recovery), &ml));
		assert_eq!(
			PqAccountOf::<Test>::get(ALICE).unwrap().role_of(SlhDsaSha2_192s),
			Some(Recovery)
		);

		// Once it exists, only a Recovery key may replace, remove or add Recovery keys.
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&TestKey::slh(2), Recovery), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&TestKey::slh(2), Routine), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&ml, Recovery), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			remove_key_unsigned(ALICE, SlhDsaSha2_192s, MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);

		// The Recovery key replaces a lost Routine key...
		let ml2 = TestKey::ml(2);
		assert_ok!(set_key(ALICE, new_key(ALICE, &ml2, Routine), &slh));
		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), ml2.public());

		// ...and can remove itself.
		assert_ok!(remove_key(ALICE, SlhDsaSha2_192s, &slh));
		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine)]);
		assert_eq!(account.nonce, 3);
		assert!(PqPublicKeyOf::<Test>::get(ALICE, SlhDsaSha2_192s).is_none());
		System::assert_last_event(
			Event::PqKeyRemoved { account: ALICE, scheme: SlhDsaSha2_192s }.into(),
		);
	});
}

#[test]
fn last_routine_key_stays() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
		assert_noop!(remove_key_unsigned(ALICE, MlDsa65, MlDsa65), Error::<Test>::NoRoutineKey);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&k, Recovery), MlDsa65),
			Error::<Test>::NoRoutineKey
		);
		assert_noop!(
			remove_key_unsigned(ALICE, SlhDsaSha2_192s, MlDsa65),
			Error::<Test>::KeyNotFound
		);
		assert_noop!(remove_key_unsigned(BOB, MlDsa65, MlDsa65), Error::<Test>::NotRegistered);
	});
}

#[test]
fn disabled_scheme_authorizes_nothing() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		assert_noop!(
			PqAccount::set_scheme_status(RuntimeOrigin::signed(ALICE), MlDsa65, false),
			DispatchError::BadOrigin
		);
		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
		System::assert_last_event(
			Event::SchemeStatusChanged { scheme: MlDsa65, enabled: false }.into(),
		);
		assert_eq!(DisabledSchemes::<Test>::get().to_vec(), vec![MlDsa65]);

		assert_noop!(
			set_key(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), &k),
			Error::<Test>::SchemeDisabled
		);
		assert_noop!(register(BOB, vec![new_key(BOB, &k, Routine)]), Error::<Test>::SchemeDisabled);

		// Turning it off twice is a no-op.
		let events = System::events().len();
		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
		assert_eq!(System::events().len(), events);

		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, true));
		assert!(DisabledSchemes::<Test>::get().is_empty());
		assert_ok!(set_key(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), &k));
	});
}

#[test]
fn message_layout() {
	new_test_ext().execute_with(|| {
		let genesis = System::block_hash(0);
		let pop = PqAccount::pop_message(&ALICE);
		assert_eq!(pop, [POP_DOMAIN, genesis.as_bytes(), &ALICE.0].concat());

		let auth =
			PqAccount::auth_message(&ALICE, 7, &AuthAction::Remove { scheme: SlhDsaSha2_192s });
		let expected =
			[AUTH_DOMAIN, genesis.as_bytes(), &ALICE.0, &7u32.to_le_bytes(), &[1, 2]].concat();
		assert_eq!(auth, expected);
	});
}

mod pq_transactions {
	use super::*;
	use crate::{VerifyPqSignature, TX_DOMAIN};
	use frame_support::{dispatch::GetDispatchInfo, pallet_prelude::TransactionSource};
	use parity_scale_codec::Encode;
	use sp_runtime::{
		traits::{AsSystemOriginSigner, DispatchTransaction},
		transaction_validity::{InvalidTransaction, TransactionValidityError},
	};

	/// A PQ pipeline cut down to the signature and the nonce, enough to show what is signed.
	type Pipeline = (VerifyPqSignature<Test>, frame_system::CheckNonce<Test>);
	const VERSION: u8 = 1;

	fn remark() -> RuntimeCall {
		RuntimeCall::System(frame_system::Call::remark { remark: vec![1, 2, 3] })
	}

	/// Signs `call` with `nonce` the way a wallet does: over the extension version, the call and
	/// the data of the extensions after `VerifyPqSignature`.
	fn signed(who: AccountId, key: &TestKey, call: &RuntimeCall, nonce: u32) -> Pipeline {
		let nonce_ext = frame_system::CheckNonce::<Test>::from(nonce);
		let hash = sp_io::hashing::blake2_256(&(VERSION, call, &nonce_ext).encode());
		let sig = key.sign(&PqAccount::tx_message(&who, &hash));
		(VerifyPqSignature::new(who, key.scheme(), sig.try_into().unwrap()), nonce_ext)
	}

	fn validate(
		ext: &Pipeline,
		call: &RuntimeCall,
	) -> Result<Option<AccountId>, TransactionValidityError> {
		let (_, _, origin) = ext.validate_only(
			RuntimeOrigin::none(),
			call,
			&call.get_dispatch_info(),
			0,
			TransactionSource::External,
			VERSION,
		)?;
		Ok(origin.as_system_origin_signer().copied())
	}

	#[test]
	fn a_routine_key_signs_a_transaction() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();

			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), Ok(Some(ALICE)));
			assert_eq!(
				PqAccount::tx_message(&ALICE, &[7; 32]),
				[TX_DOMAIN, &ALICE.0, &[7; 32]].concat()
			);
		});
	}

	#[test]
	fn the_signature_covers_the_call_and_later_extensions() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();
			let bad_proof = Err(InvalidTransaction::BadProof.into());

			// The nonce is another extension's data.
			let (sig, _) = signed(ALICE, &k, &call, 0);
			assert_eq!(validate(&(sig, frame_system::CheckNonce::from(1)), &call), bad_proof);
			// Another call.
			let other = RuntimeCall::System(frame_system::Call::remark { remark: vec![] });
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &other), bad_proof);
			// Another account with the same key cannot reuse it.
			assert_ok!(register(BOB, vec![new_key(BOB, &k, Routine)]));
			let (mut sig, nonce) = signed(ALICE, &k, &call, 0);
			sig.account = BOB;
			assert_eq!(validate(&(sig, nonce), &call), bad_proof);
		});
	}

	#[test]
	fn a_recovery_key_signs_only_key_management() {
		new_test_ext().execute_with(|| {
			let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
			assert_ok!(register(
				ALICE,
				vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
			));
			let call = remark();
			assert_eq!(
				validate(&signed(ALICE, &slh, &call, 0), &call),
				Err(InvalidTransaction::BadSigner.into())
			);

			let manage = RuntimeCall::PqAccount(crate::Call::remove_pq_key {
				scheme: MlDsa65,
				auth_scheme: SlhDsaSha2_192s,
				auth_sig: Default::default(),
			});
			assert_eq!(validate(&signed(ALICE, &slh, &manage, 0), &manage), Ok(Some(ALICE)));
		});
	}

	#[test]
	fn cheap_checks_come_before_the_verify() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			let call = remark();
			let bad_signer = Err(InvalidTransaction::BadSigner.into());

			// No keys.
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), bad_signer);

			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			// No key of the scheme.
			let (mut ext, nonce) = signed(ALICE, &k, &call, 0);
			ext.scheme = SlhDsaSha2_192s;
			assert_eq!(validate(&(ext, nonce), &call), bad_signer);
			// Wrong signature length.
			let (mut ext, nonce) = signed(ALICE, &k, &call, 0);
			ext.signature = vec![0; 10].try_into().unwrap();
			assert_eq!(validate(&(ext, nonce), &call), Err(InvalidTransaction::BadProof.into()));
			// Disabled scheme.
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), bad_signer);
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, true));
			// No balance to pay a fee.
			assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), ALICE, 0));
			assert_eq!(
				validate(&signed(ALICE, &k, &call, 0), &call),
				Err(InvalidTransaction::Payment.into())
			);
		});
	}

	#[test]
	fn an_already_authorized_origin_is_rejected() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();
			let (ext, _) = signed(ALICE, &k, &call, 0);
			let result = ext.validate_only(
				RuntimeOrigin::signed(BOB),
				&call,
				&call.get_dispatch_info(),
				0,
				TransactionSource::External,
				VERSION,
			);
			assert_eq!(result.err(), Some(InvalidTransaction::BadSigner.into()));
		});
	}
}

mod evm {
	use super::*;
	use crate::Event;
	use frame_support::{dispatch::Pays, traits::Get, weights::RuntimeDbWeight};
	use sp_core::{H160, U256};

	/// Init code that deploys the one-byte contract `STOP`.
	const INIT: [u8; 10] = [0x60, 0x00, 0x60, 0x00, 0x53, 0x60, 0x01, 0x60, 0x00, 0xf3];

	fn register_alice() {
		assert_ok!(register(ALICE, vec![new_key(ALICE, &TestKey::ml(1), Routine)]));
	}

	fn call_from(who: AccountId, max_fee_per_gas: U256) -> DispatchResultWithPostInfo {
		PqAccount::evm_call(
			RuntimeOrigin::signed(who),
			H160::repeat_byte(9),
			vec![],
			U256::zero(),
			100_000,
			max_fee_per_gas,
			None,
			vec![],
		)
	}

	#[test]
	fn creates_and_calls_a_contract_from_the_signer() {
		new_test_ext().execute_with(|| {
			register_alice();
			let balance = Balances::free_balance(ALICE);
			let info = PqAccount::evm_create(
				RuntimeOrigin::signed(ALICE),
				INIT.to_vec(),
				U256::zero(),
				100_000,
				GAS_PRICE.into(),
				None,
				vec![],
			)
			.unwrap();
			assert_eq!(info.pays_fee, Pays::Yes);
			let Some(Event::EvmCreated { account, address, succeeded }) =
				System::events().into_iter().rev().find_map(|r| match r.event {
					RuntimeEvent::PqAccount(e @ Event::EvmCreated { .. }) => Some(e),
					_ => None,
				})
			else {
				panic!("no EvmCreated event");
			};
			assert_eq!((account, succeeded), (ALICE, true));
			assert_eq!(pallet_evm::AccountCodes::<Test>::get(address), vec![0x00]);
			// The EVM bumped the nonce and charged gas.
			assert_eq!(System::account_nonce(ALICE), 1);
			let used = balance - Balances::free_balance(ALICE);
			assert!(used > 50_000 && used < 100_000, "gas fee {used}");

			assert_ok!(PqAccount::evm_call(
				RuntimeOrigin::signed(ALICE),
				address,
				vec![],
				U256::zero(),
				100_000,
				GAS_PRICE.into(),
				None,
				vec![],
			));
			System::assert_last_event(
				Event::EvmCalled { account: ALICE, target: address, succeeded: true }.into(),
			);
			assert_eq!(System::account_nonce(ALICE), 2);
		});
	}

	#[test]
	fn a_runner_error_fails_the_call() {
		new_test_ext().execute_with(|| {
			register_alice();
			// The gas price is below the base fee.
			let result = call_from(ALICE, U256::zero());
			assert_eq!(result.unwrap_err().post_info.pays_fee, Pays::Yes);
			assert_eq!(System::account_nonce(ALICE), 0);
		});
	}

	#[test]
	fn an_account_without_pq_keys_cannot_call_the_evm() {
		new_test_ext().execute_with(|| {
			let error = call_from(BOB, GAS_PRICE.into()).unwrap_err();
			assert_eq!(error.error, Error::<Test>::NotPqAccount.into());
			// Only the check's weight is used, not the gas limit's.
			let check =
				<<Test as frame_system::Config>::DbWeight as Get<RuntimeDbWeight>>::get().reads(1);
			assert_eq!(error.post_info.actual_weight, Some(check));
			assert_eq!(System::account_nonce(BOB), 0);

			let created = PqAccount::evm_create(
				RuntimeOrigin::signed(BOB),
				INIT.to_vec(),
				U256::zero(),
				100_000,
				GAS_PRICE.into(),
				None,
				vec![],
			);
			assert_eq!(created.unwrap_err().error, Error::<Test>::NotPqAccount.into());
		});
	}
}
