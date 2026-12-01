use crate::{mock::*, pallet::pallet::*, Allocation, OrderType, RequestId, MAX_ALLOCATIONS};
use frame_support::{assert_noop, assert_ok, BoundedVec};
use pallet_tranche_system::AdapterKey;
use sp_core::{ConstU32, H256, U256};
use sp_runtime::DispatchError;

const PID: u64 = 1;
const AMOUNT: u64 = 1_000;

fn valuation() -> RuntimeOrigin {
	Origin::Valuation.into()
}

fn rid(n: u8) -> RequestId {
	H256::repeat_byte(n)
}

fn request(id: RequestId) -> frame_support::dispatch::DispatchResult {
	Investments::record_investment_request(
		valuation(),
		PID,
		id,
		U256::from(7),
		1,
		H256::repeat_byte(0xbb),
		H256::repeat_byte(0xaa),
		U256::from(AMOUNT),
		OrderType::Deposit,
	)
}

fn approve(id: RequestId) -> frame_support::dispatch::DispatchResult {
	let allocations: BoundedVec<Allocation, ConstU32<MAX_ALLOCATIONS>> =
		BoundedVec::truncate_from(vec![Allocation {
			adapter: AdapterKey { address: H256::repeat_byte(0xcc), chain_id: 1 },
			amount: U256::from(AMOUNT),
		}]);
	Investments::record_investment_approval(
		valuation(),
		PID,
		id,
		U256::from(8),
		allocations,
		U256::from(AMOUNT),
	)
}

fn refund(id: RequestId) -> frame_support::dispatch::DispatchResult {
	Investments::record_investment_refund(valuation(), PID, id)
}

#[test]
fn refund_moves_a_pending_request_out_of_the_pending_set() {
	new_test_ext().execute_with(|| {
		assert_ok!(request(rid(1)));
		let requested = RequestedInvestments::<Test>::get(PID, rid(1)).unwrap();

		assert_ok!(refund(rid(1)));

		assert!(!RequestedInvestments::<Test>::contains_key(PID, rid(1)));
		let refunded = RefundedInvestments::<Test>::get(PID, rid(1)).unwrap();
		assert_eq!(refunded.requested, requested);
		System::assert_last_event(
			Event::InvestmentRefunded { product_id: PID, request_id: rid(1) }.into(),
		);
	});
}

#[test]
fn only_a_pending_request_can_be_refunded() {
	new_test_ext().execute_with(|| {
		// unknown
		assert_noop!(refund(rid(1)), Error::<Test>::RequestNotFound);
		// approved
		assert_ok!(request(rid(2)));
		assert_ok!(approve(rid(2)));
		assert_noop!(refund(rid(2)), Error::<Test>::RequestNotFound);
		// already refunded
		assert_ok!(request(rid(3)));
		assert_ok!(refund(rid(3)));
		assert_noop!(refund(rid(3)), Error::<Test>::RequestNotFound);
		// not the Valuation origin
		assert_ok!(request(rid(4)));
		assert_noop!(
			Investments::record_investment_refund(RuntimeOrigin::signed(1), PID, rid(4)),
			DispatchError::BadOrigin
		);
	});
}

#[test]
fn a_refunded_request_can_be_neither_requested_again_nor_approved() {
	new_test_ext().execute_with(|| {
		assert_ok!(request(rid(1)));
		assert_ok!(refund(rid(1)));

		assert_noop!(request(rid(1)), Error::<Test>::DuplicateRequestId);
		assert_noop!(approve(rid(1)), Error::<Test>::RequestNotFound);
	});
}
