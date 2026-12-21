//! A collection of node-specific RPC methods.
//! Substrate provides the `sc-rpc` crate, which defines the core RPC layer
//! used by Substrate nodes. This file extends those RPC definitions with
//! capabilities that are specific to this project's runtime configuration.

#![warn(missing_docs)]

use jsonrpsee::RpcModule;
use std::sync::Arc;

use bifrost_common_node::{
	cli_opt::EthApi as EthApiCmd,
	rpc::{logs_journal_config, DefaultEthConfig, FullDevDeps, GrandpaDeps, TracingConfig},
};
use bifrost_dev_runtime::{opaque::Block, AccountId, Balance, Nonce};

use sp_api::{CallApiAt, ProvideRuntimeApi};
use sp_block_builder::BlockBuilder;
use sp_blockchain::{
	Backend as BlockchainBackend, Error as BlockChainError, HeaderBackend, HeaderMetadata,
};
use sp_consensus::SelectChain;
use sp_consensus_aura::{sr25519::AuthorityId as AuraId, AuraApi};
use sp_inherents::CreateInherentDataProviders;
use sp_runtime::traits::{BlakeTwo256, Block as BlockT};

use sc_client_api::{
	backend::{Backend, StateBackend, StorageProvider},
	UsageProvider,
};
pub use sc_client_api::{AuxStore, BlockOf, BlockchainEvents};
use sc_consensus_manual_seal::rpc::{ManualSeal, ManualSealApiServer};
use sc_transaction_pool_api::TransactionPool;
use sp_core::{H160, H256};

/// [`DefaultEthConfig`] plus PQ transactions: `eth_sendRawTransaction` accepts their envelope
/// (type `0x50`), and the pool views show their sender, which their record's signature names.
pub struct PqEthConfig<C, BE>(std::marker::PhantomData<(C, BE)>);

impl<C, BE> fc_rpc::EthConfig<Block, C> for PqEthConfig<C, BE>
where
	C: ProvideRuntimeApi<Block> + StorageProvider<Block, BE> + Sync + Send + 'static,
	C::Api: pallet_pq_account::PqAccountApi<Block>,
	BE: Backend<Block> + 'static,
{
	type EstimateGasAdapter =
		<DefaultEthConfig<C, BE> as fc_rpc::EthConfig<Block, C>>::EstimateGasAdapter;
	type RuntimeStorageOverride =
		<DefaultEthConfig<C, BE> as fc_rpc::EthConfig<Block, C>>::RuntimeStorageOverride;

	fn convert_raw_transaction(
		client: &C,
		at: <Block as BlockT>::Hash,
		bytes: &[u8],
	) -> Option<Result<(<Block as BlockT>::Extrinsic, H256), String>> {
		use pallet_pq_account::PqAccountApi;
		if bytes.first() != Some(&pallet_pq_account::eth::PQ_TX_TYPE) {
			return None;
		}
		Some(match client.runtime_api().convert_pq_transaction(at, bytes.to_vec()) {
			Ok(Some(converted)) => Ok(converted),
			Ok(None) => Err("decode transaction failed".into()),
			Err(err) => Err(format!("runtime call failed: {err}")),
		})
	}

	fn pending_sender(transaction: &fc_rpc::EthereumTransaction) -> Option<H160> {
		pallet_pq_account::eth::pq_sender(transaction).map(|(from, _)| from)
	}
}

/// Instantiate all full RPC extensions.
pub fn create_full<C, P, BE, SC, CIDP>(
	deps: FullDevDeps<C, P, BE, SC, CIDP>,
	maybe_tracing_config: Option<TracingConfig>,
	pubsub_notification_sinks: Arc<
		fc_mapping_sync::EthereumBlockNotificationSinks<
			fc_mapping_sync::EthereumBlockNotification<Block>,
		>,
	>,
) -> Result<RpcModule<()>, sc_service::Error>
where
	BE: Backend<Block> + Send + Sync + 'static,
	BE::State: StateBackend<BlakeTwo256>,
	BE::Blockchain: BlockchainBackend<Block>,
	C: ProvideRuntimeApi<Block>,
	C: BlockchainEvents<Block> + UsageProvider<Block>,
	C: StorageProvider<Block, BE>,
	C: HeaderBackend<Block> + HeaderMetadata<Block, Error = BlockChainError> + 'static,
	C: CallApiAt<Block>,
	C: AuxStore,
	C: Send + Sync + 'static,
	C::Api: substrate_frame_rpc_system::AccountNonceApi<Block, AccountId, Nonce>,
	C::Api: pallet_transaction_payment_rpc::TransactionPaymentRuntimeApi<Block, Balance>,
	C::Api: BlockBuilder<Block>,
	C::Api: fp_rpc::EthereumRuntimeRPCApi<Block>,
	C::Api: fp_rpc::ConvertTransactionRuntimeApi<Block>,
	C::Api: fp_rpc_txpool::TxPoolRuntimeApi<Block>,
	C::Api: pallet_pq_account::PqAccountApi<Block>,
	C::Api: AuraApi<Block, AuraId>,
	P: TransactionPool<Block = Block, Hash = <Block as BlockT>::Hash> + ?Sized + 'static,
	SC: SelectChain<Block> + 'static,
	CIDP: CreateInherentDataProviders<Block, ()> + Send + 'static,
{
	use fc_rpc::{
		pending::AuraConsensusDataProvider, Eth, EthApiServer, EthFilter, EthFilterApiServer,
		EthPubSub, EthPubSubApiServer, Net, NetApiServer, TxPool, TxPoolApiServer, Web3,
		Web3ApiServer,
	};
	use fc_rpc_debug::{Debug, DebugServer};
	use fc_rpc_trace::{Trace, TraceServer};
	use pallet_transaction_payment_rpc::{TransactionPayment, TransactionPaymentApiServer};
	use sc_consensus_grandpa_rpc::{Grandpa, GrandpaApiServer};
	use substrate_frame_rpc_system::{System, SystemApiServer};

	let mut io = RpcModule::new(());
	let FullDevDeps {
		client_version,
		client,
		pool,
		select_chain: _,
		chain_spec: _,
		graph,
		network,
		filter_pool,
		ethapi_cmd,
		frontier_backend,
		backend: _,
		is_authority,
		overrides,
		block_data_cache,
		fee_history_limit,
		fee_history_cache,
		grandpa,
		command_sink,
		max_past_logs,
		max_block_range,
		logs_request_timeout,
		execute_gas_limit_multiplier,
		state_override_max_storage_keys,
		logs_journal_max_total_bytes,
		forced_parent_hashes,
		sync_service,
		pending_create_inherent_data_providers,
	} = deps;

	let GrandpaDeps {
		shared_voter_state,
		shared_authority_set,
		justification_stream,
		subscription_executor,
		finality_provider,
	} = grandpa;

	io.merge(System::new(Arc::clone(&client), Arc::clone(&pool)).into_rpc()).ok();
	io.merge(TransactionPayment::new(Arc::clone(&client)).into_rpc()).ok();

	io.merge(
		Grandpa::new(
			Arc::clone(&subscription_executor),
			shared_authority_set.clone(),
			shared_voter_state,
			justification_stream,
			finality_provider,
		)
		.into_rpc(),
	)
	.ok();

	// reorg-aware log journal shared by `eth_getFilterChanges` and `eth_subscribe("logs")`
	let logs_journal = Arc::new(fc_rpc::LogsJournal::with_config(
		Arc::clone(&subscription_executor),
		Arc::clone(&overrides),
		pubsub_notification_sinks.clone(),
		logs_journal_config(logs_journal_max_total_bytes),
	));

	io.merge(
		EthFilter::new(
			client.clone(),
			frontier_backend.clone(),
			pool.clone(),
			filter_pool,
			500_usize, // max stored filters
			max_past_logs,
			logs_request_timeout,
			max_block_range,
			block_data_cache.clone(),
			logs_journal.clone(),
		)
		.into_rpc(),
	)
	.ok();

	io.merge(
		Net::new(
			Arc::clone(&client),
			network.clone(),
			// Whether to format the `peer_count` response as Hex (default) or not.
			true,
		)
		.into_rpc(),
	)
	.ok();

	io.merge(
		EthPubSub::new(
			Arc::clone(&pool),
			Arc::clone(&client),
			sync_service.clone(),
			Arc::clone(&subscription_executor),
			Arc::clone(&overrides),
			pubsub_notification_sinks.clone(),
			logs_journal,
		)
		.into_rpc(),
	)
	.ok();

	io.merge(Web3::new(&client_version).into_rpc()).ok();

	if ethapi_cmd.contains(&EthApiCmd::Txpool) {
		io.merge(
			TxPool::new(Arc::clone(&client), graph.clone())
				.replace_config::<PqEthConfig<C, BE>>()
				.into_rpc(),
		)
		.ok();
	}

	// Nor any signers
	let signers = Vec::new();

	enum Never {}
	impl<T> fp_rpc::ConvertTransaction<T> for Never {
		fn convert_transaction(&self, _transaction: pallet_ethereum::Transaction) -> T {
			// The Never type is not instantiable, but this method requires the type to be
			// instantiated to be called (`&self` parameter), so if the code compiles we have the
			// guarantee that this function will never be called.
			unreachable!()
		}
	}
	let convert_transaction: Option<Never> = None;

	io.merge(
		Eth::<_, _, _, _, _, _, PqEthConfig<C, BE>>::new(
			Arc::clone(&client),
			Arc::clone(&pool),
			convert_transaction,
			Arc::clone(&sync_service),
			signers,
			Arc::clone(&overrides),
			frontier_backend.clone(),
			is_authority,
			Arc::clone(&block_data_cache),
			fee_history_cache,
			fee_history_limit,
			execute_gas_limit_multiplier,
			state_override_max_storage_keys,
			// accept legacy transactions without an EIP-155 chain id (runtime
			// `AllowUnprotectedTxs`)
			true,
			forced_parent_hashes,
			pending_create_inherent_data_providers,
			Some(Box::new(AuraConsensusDataProvider::new(client.clone()))),
		)
		.replace_config::<PqEthConfig<C, BE>>()
		.into_rpc(),
	)
	.ok();

	if let Some(tracing_config) = maybe_tracing_config {
		if let Some(trace_filter_requester) = tracing_config.tracing_requesters.trace {
			io.merge(
				Trace::new(
					client,
					trace_filter_requester,
					tracing_config.trace_filter_max_count,
					frontier_backend.clone(),
				)
				.into_rpc(),
			)
			.ok();
		}

		if let Some(debug_requester) = tracing_config.tracing_requesters.debug {
			io.merge(Debug::new(debug_requester).into_rpc()).ok();
		}
	}

	if let Some(command_sink) = command_sink {
		io.merge(
			// We provide the rpc handler with the sending end of the channel to allow the rpc
			// send EngineCommands to the background block authorship task.
			ManualSeal::new(command_sink).into_rpc(),
		)
		.ok();
	};

	Ok(io)
}
