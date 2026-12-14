use crate::cli::{Cli, Subcommand};

use bifrost_common_node::{
	cli_opt::{BackendType, BackendTypeConfig, EthApi, RpcConfig},
	service::HostFunctions,
};

use frame_benchmarking_cli::{BenchmarkCmd, SUBSTRATE_REFERENCE_HARDWARE};

use sc_cli::{SubstrateCli, WasmtimeInstantiationStrategy};
use sc_service::PartialComponents;

trait IdentifyChain {
	fn is_dev(&self) -> bool;
	fn is_testnet(&self) -> bool;
	fn is_mainnet(&self) -> bool;
	fn is_private_mainnet_hub(&self) -> bool;
	fn is_private_testnet_hub(&self) -> bool;
}

impl IdentifyChain for dyn sc_service::ChainSpec {
	fn is_dev(&self) -> bool {
		self.id().starts_with("dev")
	}
	fn is_testnet(&self) -> bool {
		self.id().starts_with("testnet")
	}
	fn is_mainnet(&self) -> bool {
		self.id().starts_with("mainnet")
	}
	fn is_private_mainnet_hub(&self) -> bool {
		self.id().starts_with("private-mainnet-hub")
	}
	fn is_private_testnet_hub(&self) -> bool {
		self.id().starts_with("private-testnet-hub")
	}
}

impl<T: sc_service::ChainSpec + 'static> IdentifyChain for T {
	fn is_dev(&self) -> bool {
		<dyn sc_service::ChainSpec>::is_dev(self)
	}
	fn is_testnet(&self) -> bool {
		<dyn sc_service::ChainSpec>::is_testnet(self)
	}
	fn is_mainnet(&self) -> bool {
		<dyn sc_service::ChainSpec>::is_mainnet(self)
	}
	fn is_private_mainnet_hub(&self) -> bool {
		<dyn sc_service::ChainSpec>::is_private_mainnet_hub(self)
	}
	fn is_private_testnet_hub(&self) -> bool {
		<dyn sc_service::ChainSpec>::is_private_testnet_hub(self)
	}
}

impl SubstrateCli for Cli {
	fn impl_name() -> String {
		"Bifrost Network".into()
	}

	fn impl_version() -> String {
		env!("SUBSTRATE_CLI_IMPL_VERSION").into()
	}

	fn description() -> String {
		env!("CARGO_PKG_DESCRIPTION").into()
	}

	fn author() -> String {
		env!("CARGO_PKG_AUTHORS").into()
	}

	fn support_url() -> String {
		env!("CARGO_PKG_HOMEPAGE").into()
	}

	fn copyright_start_year() -> i32 {
		2022
	}

	fn load_spec(&self, id: &str) -> Result<Box<dyn sc_service::ChainSpec>, String> {
		Ok(match id {
			"dev" => Box::new(bifrost_dev_node::chain_spec::development_config()),
			"testnet-local" => Box::new(bifrost_testnet_node::chain_spec::testnet_config()),
			"testnet" => Box::new(bifrost_testnet_node::chain_spec::ChainSpec::from_json_file(
				std::path::PathBuf::from("./specs/bifrost-testnet.json"),
			)?),
			"mainnet-local" => Box::new(bifrost_mainnet_node::chain_spec::mainnet_config()),
			"mainnet" => Box::new(bifrost_mainnet_node::chain_spec::ChainSpec::from_json_file(
				std::path::PathBuf::from("./specs/bifrost-mainnet.json"),
			)?),
			"private-mainnet-hub-local" => {
				Box::new(bifrost_private_mainnet_hub_node::chain_spec::private_mainnet_hub_config())
			},
			"private-mainnet-hub" => {
				Box::new(bifrost_private_mainnet_hub_node::chain_spec::ChainSpec::from_json_file(
					std::path::PathBuf::from("./specs/bifrost-private-mainnet-hub.json"),
				)?)
			},
			"private-testnet-hub-local" => {
				Box::new(bifrost_private_testnet_hub_node::chain_spec::private_testnet_hub_config())
			},
			"private-testnet-hub" => {
				Box::new(bifrost_private_testnet_hub_node::chain_spec::ChainSpec::from_json_file(
					std::path::PathBuf::from("./specs/bifrost-private-testnet-hub.json"),
				)?)
			},
			path => Box::new(bifrost_dev_node::chain_spec::ChainSpec::from_json_file(
				std::path::PathBuf::from(path),
			)?),
		})
	}
}

/// Most traces a node with a pooling wasmtime strategy runs at once. Its runtime runs at most 128
/// instances at once, shared with block import and `eth_call`, and a trace holds one until it ends.
const POOLED_MAX_TRACE_PERMITS: u32 = 64;

/// The lower `--ethapi-max-permits` to use when tracing is on and the strategy is a pooling one.
fn capped_trace_permits(cli: &Cli) -> Option<u32> {
	let pooling = matches!(
		cli.run.import_params.wasmtime_instantiation_strategy,
		WasmtimeInstantiationStrategy::Pooling | WasmtimeInstantiationStrategy::PoolingCopyOnWrite
	);
	let tracing = cli.ethapi.iter().any(|api| matches!(api, EthApi::Debug | EthApi::Trace));
	(pooling && tracing && cli.ethapi_max_permits > POOLED_MAX_TRACE_PERMITS)
		.then_some(POOLED_MAX_TRACE_PERMITS)
}

/// Parse and run command line arguments
pub fn run() -> sc_cli::Result<()> {
	let cli = Cli::from_args();

	let rpc_config = RpcConfig {
		ethapi: cli.ethapi.clone(),
		ethapi_max_permits: cli.ethapi_max_permits,
		ethapi_trace_max_count: cli.ethapi_trace_max_count,
		ethapi_trace_cache_duration: cli.ethapi_trace_cache_duration,
		eth_log_block_cache: cli.eth_log_block_cache,
		eth_statuses_cache: cli.eth_statuses_cache,
		fee_history_limit: cli.fee_history_limit,
		max_past_logs: cli.max_past_logs,
		max_block_range: cli.max_block_range,
		logs_request_timeout: cli.logs_request_timeout,
		execute_gas_limit_multiplier: cli.execute_gas_limit_multiplier,
		state_override_max_storage_keys: cli.state_override_max_storage_keys,
		logs_journal_max_total_bytes: cli.logs_journal_max_total_bytes,
		tracing_raw_max_memory_usage: cli.tracing_raw_max_memory_usage,
		frontier_backend_type: match cli.frontier_backend_type {
			BackendType::KeyValue => BackendTypeConfig::KeyValue,
			BackendType::Sql => BackendTypeConfig::Sql {
				pool_size: cli.frontier_sql_backend_pool_size,
				num_ops_timeout: cli.frontier_sql_backend_num_ops_timeout,
				thread_count: cli.frontier_sql_backend_thread_count,
				cache_size: cli.frontier_sql_backend_cache_size,
			},
		},
	};

	match &cli.subcommand {
		Some(Subcommand::Key(cmd)) => cmd.run(&cli),
		Some(Subcommand::ExportChainSpec(cmd)) => {
			let chain_spec = cli.load_spec(&cmd.chain)?;
			cmd.run(chain_spec)
		},
		Some(Subcommand::CheckBlock(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			let chain_spec = &runner.config().chain_spec;

			if chain_spec.is_dev() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_testnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_testnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_private_testnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_private_mainnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_mainnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_mainnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			}
		},
		Some(Subcommand::ExportBlocks(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			let chain_spec = &runner.config().chain_spec;

			if chain_spec.is_dev() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.database), task_manager))
				})
			} else if chain_spec.is_testnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_testnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.database), task_manager))
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_private_testnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, config.database), task_manager))
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_private_mainnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, config.database), task_manager))
				})
			} else {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.database), task_manager))
				})
			}
		},
		Some(Subcommand::ExportState(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			let chain_spec = &runner.config().chain_spec;

			if chain_spec.is_dev() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			} else if chain_spec.is_testnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_testnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_private_testnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_private_mainnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			} else if chain_spec.is_mainnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_mainnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			} else {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, config.chain_spec), task_manager))
				})
			}
		},
		Some(Subcommand::ImportBlocks(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			let chain_spec = &runner.config().chain_spec;

			if chain_spec.is_dev() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_testnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_testnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_private_testnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_private_mainnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else if chain_spec.is_mainnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_mainnet_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			} else {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, import_queue, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					Ok((cmd.run(client, import_queue), task_manager))
				})
			}
		},
		Some(Subcommand::PurgeChain(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			runner.sync_run(|config| cmd.run(config.database))
		},
		Some(Subcommand::Revert(cmd)) => {
			let runner = cli.create_runner(cmd)?;
			let chain_spec = &runner.config().chain_spec;

			if chain_spec.is_dev() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			} else if chain_spec.is_testnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_testnet_node::service::new_partial(&config, &rpc_config)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_private_testnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_private_mainnet_hub_node::service::new_partial(
							&config,
							&rpc_config,
						)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			} else if chain_spec.is_mainnet() {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_mainnet_node::service::new_partial(&config, &rpc_config)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			} else {
				runner.async_run(|config| {
					let PartialComponents { client, task_manager, backend, .. } =
						bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
					let aux_revert = Box::new(|client, _, blocks| {
						sc_consensus_grandpa::revert(client, blocks)?;
						Ok(())
					});
					Ok((cmd.run(client, backend, Some(aux_revert)), task_manager))
				})
			}
		},
		Some(Subcommand::Benchmark(cmd)) => {
			use bifrost_common_node::rpc::Block;

			let runner = cli.create_runner(cmd)?;

			runner.sync_run(|config| {
				// This switch needs to be in the client, since the client decides
				// which sub-commands it wants to support.
				match cmd {
					BenchmarkCmd::Pallet(cmd) => {
						if !cfg!(feature = "runtime-benchmarks") {
							return Err(
								"Runtime benchmarking wasn't enabled when building the node. \
							You can enable it with `--features runtime-benchmarks`."
									.into(),
							);
						}

						cmd.run_with_spec::<sp_runtime::traits::HashingFor<Block>, HostFunctions>(
							Some(config.chain_spec),
						)
					},
					BenchmarkCmd::Block(cmd) => {
						let PartialComponents { client, .. } =
							bifrost_dev_node::service::new_partial(&config, &rpc_config)?;
						cmd.run(client)
					},
					#[cfg(not(feature = "runtime-benchmarks"))]
					BenchmarkCmd::Storage(_) => Err(
						"Storage benchmarking can be enabled with `--features runtime-benchmarks`."
							.into(),
					),
					#[cfg(feature = "runtime-benchmarks")]
					BenchmarkCmd::Storage(cmd) => {
						let chain_spec = &config.chain_spec;

						match chain_spec {
							_spec if chain_spec.is_dev() => {
								use bifrost_dev_node::service;
								let params = service::new_partial(&config, &rpc_config)?;
								let db = params.backend.expose_db();
								let storage = params.backend.expose_storage();
								cmd.run(config, params.client, db, storage)
							},
							_spec if chain_spec.is_mainnet() => {
								use bifrost_mainnet_node::service;
								let params = service::new_partial(&config, &rpc_config)?;
								let db = params.backend.expose_db();
								let storage = params.backend.expose_storage();
								cmd.run(config, params.client, db, storage)
							},
							_spec if chain_spec.is_private_testnet_hub() => {
								use bifrost_private_testnet_hub_node::service;
								let params = service::new_partial(&config, &rpc_config)?;
								let db = params.backend.expose_db();
								let storage = params.backend.expose_storage();
								cmd.run(config, params.client, db, storage)
							},
							_spec if chain_spec.is_private_mainnet_hub() => {
								use bifrost_private_mainnet_hub_node::service;
								let params = service::new_partial(&config, &rpc_config)?;
								let db = params.backend.expose_db();
								let storage = params.backend.expose_storage();
								cmd.run(config, params.client, db, storage)
							},
							_spec if chain_spec.is_testnet() => {
								use bifrost_testnet_node::service;
								let params = service::new_partial(&config, &rpc_config)?;
								let db = params.backend.expose_db();
								let storage = params.backend.expose_storage();
								cmd.run(config, params.client, db, storage)
							},
							_ => panic!("Invalid chain spec"),
						}
					},
					BenchmarkCmd::Machine(cmd) => {
						cmd.run(&config, SUBSTRATE_REFERENCE_HARDWARE.clone())
					},
					_ => {
						return Err("Runtime benchmarking wasn't enabled when building the node. \
					You can enable it with `--features runtime-benchmarks`."
							.into())
					},
				}
			})
		},
		None => {
			let runner = cli.create_runner(&cli.run)?;
			let chain_spec = &runner.config().chain_spec;

			let mut rpc_config = rpc_config;
			if let Some(permits) = capped_trace_permits(&cli) {
				log::warn!(
					"--ethapi-max-permits lowered from {} to {permits}: a pooling wasmtime \
					 instantiation strategy runs at most 128 runtime instances at once, so more \
					 traces would hold up block import. Use a recreate-instance strategy for more.",
					rpc_config.ethapi_max_permits,
				);
				rpc_config.ethapi_max_permits = permits;
			}

			if chain_spec.is_dev() {
				if cli.sealing {
					runner.run_node_until_exit(|config| async move {
						bifrost_dev_node::service::new_manual(config, rpc_config)
							.map_err(sc_cli::Error::Service)
					})
				} else {
					runner.run_node_until_exit(|config| async move {
						bifrost_dev_node::service::new_full(config, rpc_config)
							.map_err(sc_cli::Error::Service)
					})
				}
			} else if chain_spec.is_testnet() {
				runner.run_node_until_exit(|config| async move {
					bifrost_testnet_node::service::new_full(config, rpc_config)
						.map_err(sc_cli::Error::Service)
				})
			} else if chain_spec.is_private_testnet_hub() {
				runner.run_node_until_exit(|config| async move {
					bifrost_private_testnet_hub_node::service::new_full(config, rpc_config)
						.map_err(sc_cli::Error::Service)
				})
			} else if chain_spec.is_private_mainnet_hub() {
				runner.run_node_until_exit(|config| async move {
					bifrost_private_mainnet_hub_node::service::new_full(config, rpc_config)
						.map_err(sc_cli::Error::Service)
				})
			} else if chain_spec.is_mainnet() {
				runner.run_node_until_exit(|config| async move {
					bifrost_mainnet_node::service::new_full(config, rpc_config)
						.map_err(sc_cli::Error::Service)
				})
			} else {
				runner.run_node_until_exit(|config| async move {
					bifrost_dev_node::service::new_full(config, rpc_config)
						.map_err(sc_cli::Error::Service)
				})
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use clap::Parser;

	fn cap(args: &[&str]) -> Option<u32> {
		capped_trace_permits(&Cli::try_parse_from([&["bifrost-node"], args].concat()).unwrap())
	}

	#[test]
	fn trace_permits_are_capped_only_on_pooling_nodes_that_trace() {
		assert_eq!(cap(&["--ethapi", "debug"]), Some(POOLED_MAX_TRACE_PERMITS));
		assert_eq!(cap(&["--ethapi", "txpool,trace", "--ethapi-max-permits", "100"]), Some(64));
		assert_eq!(
			cap(&["--ethapi", "trace", "--wasmtime-instantiation-strategy", "pooling"]),
			Some(64)
		);
		assert_eq!(cap(&["--ethapi", "debug", "--ethapi-max-permits", "64"]), None);
		assert_eq!(cap(&["--ethapi", "txpool"]), None);
		assert_eq!(cap(&[]), None);
		assert_eq!(
			cap(&[
				"--ethapi",
				"debug,trace",
				"--wasmtime-instantiation-strategy",
				"recreate-instance-copy-on-write"
			]),
			None
		);
	}
}
