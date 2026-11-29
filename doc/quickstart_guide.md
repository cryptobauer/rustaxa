Quickstart Guide
-------------------

### Pre-requisites

* A sufficient-sized and secure machine (Physical, VM or in the Cloud) with Ubuntu pre-installed on it
* System requirements:
    * CPU:  min. 2 cores
    * RAM: min. 4 GB
    * Disk space –  > 50GB (blockchain and OS)
    * Disk Partitions  
      Recommended to create dedicated partition for storing blockchain database (data); sizing to be adjusted according to the size of the actual blockchain.

      for other partitions, setup and sizing, follow the best practice for ubuntu installation

    * Network – the network should be reliable and fast (high speed connection with low latency), and the machine accessible via public IP
    * 2 x 1Gb >= Network adapter (second Network Interface Card (NIC) as a standby or failover interface in case the primary NIC fails. Can also be used for load balancing)

### Configure a local devnet node

The example binds P2P to port 10002 and RPC to HTTP port 7777 and WebSocket
port 8777 on loopback. It has an empty boot-node list for local inspection.
For a networked devnet configuration, generate the devnet profile with its
boot peers. [Example node TOML](example_config.toml)

To use the example, run these commands from the repository root.

```sh
mkdir -p operator
cp doc/example_config.toml operator/config.toml
cd operator
/build/bin/taraxad --command config --chain devnet \
  --config config.toml --wallet wallet.json --genesis genesis.json
```

The config command validates the TOML and creates missing wallet and genesis
inputs. For restart, use the wallet and genesis that belong to the qualified
store. The example expects the primary database at `data/db/db` and the
concrete state at `data/db/state_db`, relative to the working directory.

```sh
/build/bin/taraxad --config config.toml --wallet wallet.json --genesis genesis.json
```

On startup, the daemon checks the store identity against genesis. Keep the two
stores and their finalized history together. [Release qualification](evm_cutover_validation.md)

# Taraxa docker image

There are 2 taraxa docker images:

### taraxa-builder:latest 
Contains all dependencies required for building taraxa-node project, you can create local taraxa-builder image 
by running this command in root directory:

    DOCKER_BUILDKIT=1 docker build --progress=plain --target builder -t taraxa-builder:latest .
    

### taraxa-node:latest
Contains final taraxad binary + config. All dependencies are linked statically. To create taraxa-node image, run: 

    DOCKER_BUILDKIT=1 docker build --progress=plain -t taraxa-node:latest .
