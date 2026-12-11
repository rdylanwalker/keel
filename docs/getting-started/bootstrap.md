# Stage 0 Bootstrap

Stage 0 initializes the seed management cluster and GitOps repository layout (`clusters/management/`, `providers/registry.yaml`, `catalog/`, and `tenants/default/`).

Every Stage 0 target that ends with a reachable cluster installs the same seed control-plane layout (Flux CD, PKO v2, S3 state backend, SOPS/`age`, Kyverno, cert-manager, Envoy Gateway, Prometheus, Flagger, and the in-cluster Rauthy IdP unless you pass `--oidc-issuer` or `--oidc-provider none`) regardless of where the management cluster runs. After Stage 0, Flux adopts these components as protected management add-ons under `clusters/management/core-addons/`, so you upgrade and roll them back through Git.

> **Alpha: no upgrade path between breaking releases.** Keel is alpha. A release marked as breaking (a `!` / `BREAKING CHANGE` entry in the changelog) does not migrate existing clusters, GitOps repositories or tenant repositories: start over with a fresh `keel bootstrap init` on a new cluster and a new repository.

## Requirements

For a local `kind` management cluster plus one workload `kind` cluster (measured with v0.12.0):

- **Host:** 8 CPU cores (4 minimum), 16 GB RAM with about 12 GB free, 30 GB free disk. The management node peaks at about 7 GiB of memory, holds about 17 GB of container images, and the first PKO preview pulls the 3.5 GB `pulumi/pulumi` image.
- **OS:** Linux x86_64 or WSL2 (tested).
- **Tools on `PATH`:** `docker`, `kind`, `pulumi`, `helm`, `kubectl`, `git`, `sops` (3.12.1 or later) and `age-keygen` (from `age` 1.3 or later); `keel serve` calls `sops` and `age-keygen`. Before it creates anything, `keel bootstrap init` checks the tools it runs (`git`, `kubectl`, `pulumi`, `age-keygen`, plus `docker` for `--target kind`) and fails with one message listing every tool that is missing or too old; a missing `kind` only warns. `keel serve` logs a warning at startup when `git`, `sops` or `age-keygen` is missing or too old. Keel generates and accepts only post-quantum `age` keys (`age1pq1...` / `AGE-SECRET-KEY-PQ-1...`), which older `age` releases cannot create. Without `kind`, bootstrap silently skips clearing stale Stage 0 state and setting up the registry mirror.
- **Free host ports:** `8080` (`keel serve`, change it with `--bind`) and `8888` (HTTPS ingress; must be free because the IdP URL contains it). The Forgejo port-forward (with `--with-forge`) prefers `3000` and falls back to a random free port.
- **Memory limits:** WSL2 gets half of the host RAM by default, and Docker Desktop has its own limit. On a 16 GB host, raise it to about 12 GB (for WSL2, `memory=12GB` under `[wsl2]` in `%UserProfile%\.wslconfig`, then `wsl --shutdown`).
- **inotify limits:** if pods fail with `too many open files`, raise `fs.inotify.max_user_watches` and `fs.inotify.max_user_instances` as described in the [kind known issues](https://kind.sigs.k8s.io/docs/user/known-issues/#pod-errors-due-to-too-many-open-files).

## Supported Targets

| Target | Flag | Status |
| :--- | :--- | :--- |
| Local `kind` | `--target kind` | Tested in live E2E (with `--with-forge`) |
| Existing cluster | `--target kubeconfig` | Experimental: existing `k3s`, `k3d`, `Talos`, or managed Kubernetes cluster; not covered by E2E |
| AWS / GCP / Azure | `--target aws\|gcp\|azure` | Experimental and untested: single-node `k3s` on a 4 GB VM |
| Proxmox VE / Hetzner | `--target proxmox\|hetzner` | Experimental and untested: single-node `k3s` on an 8 GB VM |

## 1. Initialize the Management Cluster

### Local `kind` Management Cluster

Pass `--local-dev-docker-socket-exception` on local `kind` clusters so Stage 0 mounts `/var/run/docker.sock` into the management node, deploys `keel-docker-proxy` in `flux-system`, and injects `DOCKER_HOST` into `kind` PKO v2 workspace pods (via an explicit Kyverno `PolicyException`) while keeping tenant namespaces `restricted` PSS compliant:

```bash
keel bootstrap init \
  --target kind \
  --cluster-name keel-mgmt \
  --local-dev-docker-socket-exception \
  --with-forge \
  --repo-dir ./keel-gitops
```

> **Warning: `--local-dev-docker-socket-exception` gives up host and tenant isolation.** `keel-docker-proxy` exposes the host Docker socket on port 2375 without authentication. Its NetworkPolicy admits every PKO workspace pod, selected by a label that any tenant pod can also set, and Docker API access amounts to root on the host. Use the flag only on a throwaway machine, do not treat tenants as isolated while it is enabled, and leave it out if you do not need nested `kind` clusters.

This takes about 3 minutes on a host that already has the `kindest/node` image. The node's kubelet pulls up to 5 images in parallel (`serializeImagePulls: false`; kubelet's default is one at a time), so a large image such as the PKO workspace does not hold up other pods. The `kind-cluster` workload blueprint configures every node the same way. `--with-forge` installs an in-cluster Forgejo so Flux can pull the repository and PRs work; without it (or a network `--git-url`), Flux cannot read the repository and nothing you merge is deployed (see [In-Cluster Flux Pull-Polling](#core-controllers-installed-out-of-the-box) below).

### Existing Cluster (`kubeconfig`)

```bash
keel bootstrap init \
  --target kubeconfig \
  --kubeconfig ~/.kube/config \
  --context my-mgmt-cluster \
  --repo-dir ./keel-gitops
```

#### Local `k3d` (`k3s`) Example

This example is not covered by automated tests.

Disable `k3d`'s bundled Traefik ingress so Envoy Gateway (`keel-ingress`) can bind ports cleanly, and expose `:8888` for Rauthy OIDC:

```bash
k3d cluster create keel-mgmt \
  --k3s-arg "--disable=traefik@server:*" \
  -p "8888:8888@loadbalancer" \
  --wait

keel bootstrap init \
  --target kubeconfig \
  --cluster-name keel-mgmt \
  --context k3d-keel-mgmt \
  --with-forge \
  --repo-dir ./keel-gitops
```

> **Talos Note:** Talos does not ship a default `StorageClass` out of the box—install a provisioner such as `local-path-provisioner` (marked as default `StorageClass`) before running `keel bootstrap init --target kubeconfig` so SeaweedFS and Rauthy PVCs can bind. Also note that `talosctl cluster create docker` requires nested cgroup delegation not available under WSL2 cgroups v2 (use `talosctl cluster create qemu` or a VM/bare-metal Talos node).

### Public Cloud Management Clusters (AWS, Azure, GCP)

Stage 0 can bootstrap onto public cloud providers by running provider Pulumi programs (`deploy/bootstrap/<provider>/Pulumi.yaml`).

> **Experimental and untested.** No automated test runs these programs; CI only checks the files. They default to 4 GB instances, which are **not** free tier and are probably too small: a local management node alone peaks at about 7 GiB of memory. Override the size in the program config if you try them, and please [report the result](https://github.com/rdylanwalker/keel/issues/new/choose).

#### 1. Amazon Web Services (`--target aws`)
Uses `deploy/bootstrap/aws/Pulumi.yaml` (`pulumi/aws`) with a `t3.medium` EC2 instance (4 GB), 30 GB gp3 root disk, and versioned S3 Pulumi state bucket.

```bash
# Acquire credentials via aws iam (or AWS Console)
export AWS_ACCESS_KEY_ID="AKIAIOSFODNN7EXAMPLE"
export AWS_SECRET_ACCESS_KEY="wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
export AWS_REGION="us-east-1"

# Initialize Stage 0 AWS seed management cluster
keel bootstrap init \
  --target aws \
  --cluster-name keel-mgmt \
  --region us-east-1 \
  --repo-dir ./keel-gitops
```

#### 2. Microsoft Azure (`--target azure`)
Uses `deploy/bootstrap/azure/Pulumi.yaml` (`pulumi/azure-native`) with a `Standard_B2s` VM (4 GB), 30 GB OS disk, protected Resource Group, and Blob Storage state container.

```bash
# Acquire credentials via az ad sp create-for-rbac (or Azure Portal)
export ARM_CLIENT_ID="<client_id>"
export ARM_CLIENT_SECRET="<client_secret>"
export ARM_TENANT_ID="<tenant_id>"
export ARM_SUBSCRIPTION_ID="<subscription_id>"
export AZURE_LOCATION="eastus"

# Initialize Stage 0 Azure seed management cluster
keel bootstrap init \
  --target azure \
  --cluster-name keel-mgmt \
  --region eastus \
  --repo-dir ./keel-gitops
```

#### 3. Google Cloud Platform (`--target gcp`)
Uses `deploy/bootstrap/gcp/Pulumi.yaml` (`pulumi/gcp`) with an `e2-medium` VM (4 GB) in `us-central1-a`, 20 GB `pd-standard` boot disk, and versioned GCS state bucket.

```bash
# Acquire credentials via gcloud iam service-accounts (or GCP Console)
export GOOGLE_CREDENTIALS="$(cat ./gcp-key.json)" # or GOOGLE_APPLICATION_CREDENTIALS
export GCP_PROJECT="my-project-id"
export GCP_ZONE="us-central1-a"

# Initialize Stage 0 GCP seed management cluster
keel bootstrap init \
  --target gcp \
  --cluster-name keel-mgmt \
  --region us-central1 \
  --repo-dir ./keel-gitops
```

> **Testing Without In-Cluster Controllers (`--skip-core-install`):** To validate cloud infrastructure provisioning without deploying Kubernetes controllers onto the newly booted VM, append `--skip-core-install`.

#### k3s Packaged Components

The AWS, Azure, GCP, Hetzner, and Proxmox VE programs install single-node `k3s` with `INSTALL_K3S_EXEC="server --disable=traefik ..."` (cloud-init on first boot; on Proxmox VE once over SSH after cloud-init finishes):

| k3s packaged component | Status | Owner |
| --- | --- | --- |
| Traefik ingress | **Disabled** (`--disable=traefik`) | — Envoy Gateway (`keel-ingress`) is the only ingress/Gateway controller, so the two never compete for ports `80`/`443` or `LoadBalancer` addresses |
| ServiceLB (`klipper-lb`) | Enabled | k3s — exposes the Envoy Gateway `LoadBalancer` Service on the node IP |
| `local-path` provisioner | Enabled | k3s — default `StorageClass` for SeaweedFS, Rauthy, and Forgejo PVCs |
| `metrics-server` | Enabled | k3s — resource metrics API |
| CoreDNS | Enabled | k3s — Stage 0 adds rewrites that point the Forgejo host (with `--with-forge`) and the IdP host (built-in Rauthy only) at the `keel-ingress` Envoy proxy |

These k3s-owned components are reconciled by k3s from `/var/lib/rancher/k3s/server/manifests`, not by Flux, and are not Keel catalog add-ons. Do not delete them, and do not install a second ingress controller on the management cluster.

For an existing cluster you installed yourself, pass `--disable=traefik` to `k3s` (or `--k3s-arg "--disable=traefik@server:*"` for `k3d`) and attach it with `--target kubeconfig`.

> **Existing clusters:** the install script runs only on first boot, and the node resources ignore later changes to it (`ignoreChanges`), so `keel bootstrap recover` never restarts or replaces a protected node because of a script edit. Nodes created before Traefik was disabled keep it until you migrate them by hand. Add `disable: [traefik]` to `/etc/rancher/k3s/config.yaml` and run `systemctl restart k3s`. If `kubectl -n kube-system get helmchart traefik traefik-crd` still returns either chart, delete it.

### Proxmox VE and Hetzner

`--target proxmox` (`deploy/bootstrap/proxmox/Pulumi.yaml`, `bpg/proxmox` 0.71.0 through the Pulumi Terraform bridge) and `--target hetzner` (`deploy/bootstrap/hetzner/Pulumi.yaml`, `pulumi/hcloud`) work like the cloud targets: they create a protected VM, install single-node `k3s`, read `/etc/rancher/k3s/k3s.yaml` over SSH with its `127.0.0.1` server rewritten to the node IP, export it as the secret `kubeconfig` stack output (the fetch step logs nothing and its output is encrypted in the Stage 0 state), and `keel bootstrap init` continues with the seed install on that cluster.

> **Experimental and untested.** No automated test runs these programs; CI only checks the files. Please [report the result](https://github.com/rdylanwalker/keel/issues/new/choose) if you try them.

**SSH access.** Both programs generate an ED25519 key pair (`tls:index:PrivateKey`); nothing has to be passed in. The public key goes onto the node (Proxmox cloud-init user, Hetzner project SSH key `<cluster>-cp`). The private key exists only in the encrypted Stage 0 Pulumi state and is never printed or exported.

**Network.** Your workstation must reach the node on TCP `22` (SSH, to install `k3s` on Proxmox and to read the kubeconfig) and `6443` (Kubernetes API, used by the rest of the bootstrap and by `keel serve`). The node needs outbound HTTPS to `get.k3s.io` and the container registries.

**Program settings.** `keel bootstrap init` sets `clusterName`, plus `proxmox:endpoint`, `region` and `distro` when `--proxmox-url`, `--region` or `--distro` is given; every other setting below has a default. Neither program reads `region` (Hetzner uses `location`). To change one, copy the program directory, edit the `default:` values, and pass the copy with `--pulumi-program-dir`. Both targets install `k3s`, so `--distro talos` is refused unless you pass your own program; for Talos, install it yourself and use `--target kubeconfig`.

#### Proxmox VE (`--target proxmox`)

Clones a 4 vCPU / 8 GB VM (`vmId` 9100, 64 GB boot disk on `scsi0` in `local-lvm`, DHCP on `vmbr0`) on node `pve1` from template `9000`, injects the SSH key for user `keel` through the VM's built-in cloud-init drive, waits for cloud-init, and installs `k3s` over SSH. No `snippets` datastore and no SSH access to the Proxmox node are needed.

- **Template:** VM `9000` (`templateVmId`) must be a cloud-init image (for example the Ubuntu 24.04 cloud image) with `qemu-guest-agent` installed and enabled, and its boot disk must be on `scsi0` (`diskInterface`). The provider matches the clone's disks to the template's by interface: if the template boots from another interface (for example `virtio0`), the clone gets an extra blank 64 GB disk and keeps booting from the small image disk, so set `diskInterface` to the template's boot interface in a copied program. VM ID `9100` (`vmId`) must be free. If your template has another ID, copy the program and change `templateVmId`. The VM address is the first IPv4 address the guest agent reports for the first NIC. Give the VM a DHCP reservation: the kubeconfig and the k3s certificate (`--tls-san`) use that address.

  A template that matches the defaults, built on the Proxmox node:

  ```bash
  wget https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img
  virt-customize -a noble-server-cloudimg-amd64.img --install qemu-guest-agent   # from libguestfs-tools
  qm create 9000 --name ubuntu-2404-cloudinit --memory 2048 --net0 virtio,bridge=vmbr0 \
    --scsihw virtio-scsi-single --agent enabled=1 --serial0 socket --vga serial0
  qm set 9000 --scsi0 local-lvm:0,import-from=$PWD/noble-server-cloudimg-amd64.img
  qm set 9000 --ide2 local-lvm:cloudinit --boot order=scsi0
  qm template 9000
  ```

- **No host firewall.** Unlike the AWS, GCP and Hetzner programs, the Proxmox program creates no firewall: SSH (`22`) and the k3s API (`6443`) are open to everything that can reach the VM on `networkBridge`. Put the VM on a VLAN or behind a PVE firewall that allows them only from your management workstation.
- **Credentials** come from the environment: `PROXMOX_VE_API_TOKEN` (or `PROXMOX_VE_USERNAME` and `PROXMOX_VE_PASSWORD`), plus `PROXMOX_VE_INSECURE=true` for a self-signed PVE certificate. `--proxmox-url` sets the API endpoint; without it, set `PROXMOX_VE_ENDPOINT`.
- **Token privileges:** the token must be able to clone, configure, start, and read guest-agent data from the VM. Without the guest-agent privilege the provider never sees the VM address, and the run times out waiting for the agent, which looks like a template problem. One way to set this up (on PVE 8, replace `VM.GuestAgent.Audit` with `VM.Monitor`):

  ```bash
  pveum role add KeelStage0 -privs "Datastore.AllocateSpace Datastore.Audit SDN.Use Sys.Audit \
    VM.Allocate VM.Audit VM.Clone VM.Config.CDROM VM.Config.CPU VM.Config.Cloudinit VM.Config.Disk \
    VM.Config.HWType VM.Config.Memory VM.Config.Network VM.Config.Options VM.PowerMgmt VM.GuestAgent.Audit"
  pveum user add keel@pve
  pveum aclmod / -user keel@pve -role KeelStage0
  pveum user token add keel@pve stage0 --privsep 0   # the token inherits the user's role
  ```

- **Settings:** `nodeName`, `vmId`, `templateVmId`, `datastoreId`, `networkBridge`, `cores`, `memoryMb`, `diskSizeGb`, `diskInterface`, `sshUser`.
- **Workload clusters:** once the management cluster runs, the seeded [`proxmox-k3s-cluster` blueprint](../catalog/provider-examples.md#proxmox-ve-k3s-cluster-proxmox) builds more single-node `k3s` clusters on the same template the same way, from the tenant's PKO workspace instead of your workstation.

```bash
export PROXMOX_VE_API_TOKEN='keel@pve!stage0=<token-secret>'
export PROXMOX_VE_INSECURE=true   # self-signed PVE certificate only

keel bootstrap init \
  --target proxmox \
  --proxmox-url https://pve.example.com:8006 \
  --cluster-name keel-mgmt \
  --repo-dir ./keel-gitops
```

#### Hetzner Cloud (`--target hetzner`)

Creates a `cx32` server (4 vCPU / 8 GB, `ubuntu-24.04`, `fsn1`) with delete and rebuild protection, installs `k3s` from cloud-init `userData`, and attaches a protected firewall when the server is created, so the node is filtered from first boot. The firewall opens `22` and `6443` to `allowedManagementCidrs` (default: anywhere) and `443` to everyone; narrow `allowedManagementCidrs` to your address in a copied program for anything but a throwaway test. SSH uses `root`.

- **Credentials:** `HCLOUD_TOKEN` (a read/write project API token).
- **Settings:** `location`, `serverType`, `image`, `sshUser`, `allowedManagementCidrs`. `--region` is ignored; set `location` instead.
- **Plugins:** besides `hcloud`, `command` and `tls`, the program uses the `std` provider to turn the firewall ID into the integer the server takes; Pulumi downloads it on the first run.

```bash
export HCLOUD_TOKEN="<project-api-token>"

keel bootstrap init \
  --target hetzner \
  --cluster-name keel-mgmt \
  --repo-dir ./keel-gitops
```

### Core Controllers Installed Out of the Box

By default, `keel bootstrap init` installs the core control-plane components with protected Stage 0 Pulumi programs. The Helm charts come from `deploy/bootstrap/control-plane/Pulumi.yaml` (stack `stage0-control-plane-<cluster>`), and in-cluster Rauthy comes from `deploy/bootstrap/control-plane-rauthy/Pulumi.yaml`. Raw seed manifests are applied with `kubectl`. After Stage 0, the protected HelmReleases and Kustomizations in `clusters/management/core-addons/` adopt each release in place, reconciled by the `flux-system/core-addons` Kustomization. From then on Flux owns these components, and you upgrade or roll back each one as a management add-on PR (`catalog/core/<id>`):

- **Namespaces:** `flux-system`, `keel-system`, `keel-previews`
- **SeaweedFS (`s3-state-backend`, chart `4.56.0`):** In-cluster S3-compatible state backend in `keel-system`, with the versioned `pulumi-state` bucket. Tenants get scoped identities limited to `tenants/<id>/*`, never the admin keys.
- **Flux CD (`flux2`, chart `2.20.0`):** GitOps source, kustomize, and helm controllers in `flux-system`, with the multitenancy lockdown enabled (`--no-cross-namespace-refs=true`, default ServiceAccount impersonation). After Stage 0, the protected `flux-system/flux2` HelmRelease in `clusters/management/core-addons/flux2.yaml` adopts this release, so Flux upgrades and rolls back itself from Git
- **Kyverno (chart `3.10.0`):** A single admission controller release in `keel-system`, plus Keel's seed policies (including `local-kind-docker-socket-exception` and `keel-docker-proxy` in `flux-system` when `--local-dev-docker-socket-exception` is passed)
- **Pulumi Kubernetes Operator (PKO v2, chart `2.10.1`):** Infrastructure operator in `keel-system` plus the `management-cluster-core` `Stack`. The operator trusts the Keel CA through the public `keel-ca-bundle` ConfigMap (see [Git Repositories](git-repositories.md#how-pko-clones-the-in-cluster-forgejo)). A management add-on PR for PKO can change only the chart version, `replicaCount`, `controller.logLevel`/`controller.logFormat`, and sizing and scheduling; its CA trust settings, security contexts and RBAC are locked, so an upgrade that sets any other value (including the old `controller.replicas` or `controller.securityContext` keys) is rejected with `400`.
- **Envoy Gateway (`envoy-gateway`):** Gateway API controller in `keel-system` with `GatewayClass` `keel-envoy` and `Gateway` `keel-ingress` (HTTP on port `80`; HTTPS on `8888` and `443` using `keel-system/keel-wildcard-tls`)
- **Prometheus (`prometheus`) & Flagger (`flagger`):** Telemetry (`http://prometheus.keel-system:9090`) and progressive canary delivery controller (`meshProvider: gatewayapi:v1`) in `keel-system`
- **cert-manager (`cert-manager`, chart `v1.21.3`):** Certificate controller in `keel-system` that issues the self-signed control-plane CA (`keel-ca-issuer`) and the `keel-system/keel-wildcard-tls` certificate used by the `keel-ingress` Gateway
- **Rauthy (`rauthy`):** Lightweight Rust in-cluster OIDC identity provider in `keel-system` with built-in Admin UI (`https://idp.keel.local:8888/auth/v1/admin`) seeded with `keel-system/rauthy-config`, `keel-admins` + `tenant-default` groups, `keel-server` PKCE client, and initial admin credentials (configured with `restricted` PSS `securityContext`; skipped if `--oidc-issuer` or `--oidc-provider none` is supplied). After Stage 0, the protected Flux Kustomization `flux-system/rauthy` (`clusters/management/core-addons/rauthy.yaml`) adopts it from `clusters/management/addons/rauthy/`, with the version pinned by `spec.images[].newTag`; the `keel-system/rauthy-config` Secret stays Stage 0-managed and is never stored in Git

To initialize only the cluster and GitOps repository without installing the core controllers onto the cluster, pass `--skip-core-install`:

```bash
keel bootstrap init \
  --target kind \
  --cluster-name keel-mgmt \
  --skip-core-install \
  --repo-dir ./keel-gitops
```

> **In-Cluster Flux Pull-Polling:** If the GitOps repository is not reachable over the network (no `--with-forge`, and no `--git-url` with an `http(s)://`, `ssh://` or `git://` URL), cluster pods cannot clone it. `keel bootstrap init` then skips the in-cluster Flux sync manifests (`GitRepository` and root `Kustomization`s), and the control-plane add-ons stay Stage 0-only: no Flux reconciliation, and no management API upgrades or rollbacks. Re-running `keel bootstrap init`/`recover` with a newer CLI does not apply newer add-on versions either. Bootstrap prints a note. To hand the add-ons to Flux, push the repository to a network Git remote and re-run with `--git-url`, or use `--with-forge`.

### Optional Add-ons, OIDC & Git Remotes

- `--with-forge` — Installs an in-cluster Forgejo instance in `keel-system` and points Flux + `.keel/config.yaml` at it. It also prepares Forgejo for per-tenant repositories: it creates the private `keel-tenants` organisation, the restricted `keel-tenant-reader` bot (password in `keel-system/keel-forgejo-tenant-reader`) and its read-only `tenant-readers` team. It also turns off repository forks, local sign-up and organisation creation by non-admins. See [Per-tenant repository foundations](git-repositories.md#per-tenant-repository-foundations). Forgejo then becomes a Flux-managed management add-on (`clusters/management/core-addons/forgejo.yaml`, `catalog/core/forgejo`). Its data is ephemeral by default (persistence disabled): repositories are lost whenever the Forgejo pod is replaced, so the management API refuses Forgejo upgrades and rollbacks until you back up the repository (`forgejo dump` or a pushed mirror) and set `persistence.enabled: true` in `core-addons/forgejo.yaml` directly in Git.
- `--with-keel-server` — Runs `keel-server` inside the cluster as a Flux-managed management add-on (`clusters/management/core-addons/keel-server.yaml`, `clusters/management/addons/keel-server/`, `catalog/core/keel-server`). The image is pinned to the release of the `keel` CLI you bootstrap with. Requires `--repo-dir` plus either `--with-forge` or an HTTP(S) `--git-url` (not both), because the add-on reaches Git through the seed push and the pod clones the GitOps repository on start. See [Running keel-server In-Cluster](../operations/in-cluster-server.md).
- `--git-url <URL>` — Connects an external GitHub, GitLab, or Forgejo/Gitea repository (with `KEEL_GIT_TOKEN` / `--git-token` for private repos and PRs). The URL must not embed credentials (`https://user:token@...`): bootstrap rejects it, because the URL is committed to `keel.yaml` and printed. See [Git Repositories & Forges](git-repositories.md).
- `--admin-username` / `--admin-password` — Customizes the initial admin account seeded into in-cluster Rauthy (`keel-system/rauthy-config`) and added to `keel-admins`. When omitted, `keel bootstrap init` generates a random password and prints it in the bootstrap summary.
- `--oidc-provider <rauthy|none>` — Selects the Stage 0 in-cluster OIDC provider (defaults to `rauthy`; pass `none` to skip in-cluster IdP installation).
- `--oidc-issuer <URL>` / `--oidc-client-id <ID>` — Connects an external OIDC provider instead of installing in-cluster Rauthy.
- `--oidc-public-url <URL>`: the public HTTPS URL of in-cluster Rauthy. The default is `https://idp.keel.local:8888`. The OIDC issuer becomes `<url>/auth/v1`, and the Forgejo and portal hosts are derived from the parent domain (`forgejo.<domain>`, `keel.<domain>`). Ingress uses a self-signed CA (`keel-system/keel-wildcard-tls`), which `keel serve` trusts automatically. Your browser will warn about it unless you import that CA.
- `tenant-default` gets its own repository (`keel-tenants/<monorepo>-tenant-default` on Forgejo/Gitea, `<owner>/<monorepo>-tenant-default` on GitHub/GitLab) and a read-only credential that works on that repository only, exactly like tenants created later. The operator `--git-token` and the platform repository's read token are never shared with tenants. A remote `--git-url` therefore requires `--git-token` (checked before anything is created). If `tenant-default` cannot be provisioned, bootstrap still prints its summary, including the one-time admin password, and then exits with an error; re-run it once the cause is fixed.
- The summary's `Seed Git Repo` line is the local working copy (`--repo-dir`) and `Git Origin` is its real `origin`: the local bare repository (`./keel-gitops.git`) without a forge, the `--git-url` repository, or with `--with-forge` the in-cluster Forgejo Service URL (`http://forgejo-http.keel-system.svc.cluster.local:3000/keel/infra-gitops.git`). That URL is not reachable from your machine; `keel serve` port-forwards Forgejo and rewrites `origin` to `http://127.0.0.1:3000/keel/infra-gitops.git` (another port if 3000 is taken). It does not restore the old URL when it stops, so that remote only answers while `keel serve` runs (see [Known limitations](../reference/known-limitations.md)). A `Note:` line reports whether the `tenant-default` repository was `created and seeded` or already `existing`.
- `KEEL_FORGEJO_ADMIN_PASSWORD` (environment): overrides the generated Forgejo admin password, which is stored in `keel-system/keel-forgejo-admin`.


### Stage 0 State, Passphrase & Escrow

Stage 0 is a set of Pulumi stacks named `stage0-<program>-<cluster>`, for example `stage0-kind-keel-mgmt` and `stage0-control-plane-keel-mgmt`. Their state is durable and kept per cluster:

- `~/.config/keel/stage0/<cluster>/state/`: the local Pulumi backend.
- `~/.config/keel/stage0/<cluster>/programs/<program>/`: the materialized programs and encrypted stack config.
- `~/.config/keel/stage0/<cluster>/pulumi-passphrase`: a generated passphrase (`0600`). It is also stored in `keel-system/keel-stage0-pulumi-passphrase`.

The root directory is `$KEEL_CONFIG_DIR`, or `$XDG_CONFIG_HOME/keel`, or `~/.config/keel`. Set `PULUMI_CONFIG_PASSPHRASE` to supply your own passphrase. If the state directory holds stacks but no passphrase file, bootstrap stops instead of generating a new passphrase that could not decrypt them: set `PULUMI_CONFIG_PASSPHRASE`, or remove `~/.config/keel/stage0/<cluster>/` to start over.

When the in-cluster SeaweedFS is used, Stage 0 also escrows every stack to `s3://pulumi-state/stage0/<cluster>/`. It turns on bucket versioning, or falls back to timestamped snapshots if the backend rejects versioning. This escrow lives **inside the management cluster**: it lets you repair broken add-ons, but it is lost with the cluster. Copy `~/.config/keel/stage0/<cluster>/` somewhere else if you need a backup. When a passphrase is generated, bootstrap prints a notice with its location: **copy the passphrase into your vault.** The notice is repeated on every run until one completes and shows it in the summary; if a run fails first (for example Docker is down or Pulumi errors), the notice is printed to stderr with the error. A marker file next to the passphrase (`pulumi-passphrase.escrow-pending`, `0600`) tracks this. See [Break-Glass Recovery](../operations/break-glass-recovery.md).

Stage 0 core resources carry `protect: true`. To tear the stack down deliberately with Pulumi, you first need `pulumi state unprotect --all`. Deleting the cluster skips this.

## 2. Configure Local DNS

The Stage 0 ingress (Envoy Gateway `keel-ingress`, port `8888`) serves Rauthy and, with `--with-forge`, Forgejo over HTTPS. Add both hosts, plus any app host you plan to use (such as `podinfo.keel.local`), to `/etc/hosts`, or `C:\Windows\System32\drivers\etc\hosts` for a Windows browser:

```text
127.0.0.1 idp.keel.local forgejo.keel.local podinfo.keel.local
```

The `keel serve` process needs these entries as well as your browser: it calls the IdP at `https://idp.keel.local:8888`. Without them, OIDC discovery fails without an error message and the login page is blank.

The `forgejo.keel.local` entry is needed so PR links printed by the CLI and shown in the GUI resolve. On every target, Stage 0 also adds CoreDNS rewrites so pods reach the same hostnames through the Envoy Gateway `keel-ingress` service. It rewrites the Forgejo host whenever `--with-forge` is set, because tenant and preview PKO Stacks clone it over HTTPS (see [How PKO clones the in-cluster Forgejo](git-repositories.md#how-pko-clones-the-in-cluster-forgejo)), and the IdP host only for the built-in Rauthy. An external `--oidc-issuer` host is never rewritten.

## 3. Start the Control Plane Server

```bash
keel serve --repo-dir ./keel-gitops    # binds 127.0.0.1:8080 by default
```

Stop it with **Ctrl+C**, `SIGTERM` or `SIGHUP`; each stops its `kubectl port-forward` processes. Only `kill -9` leaves them running, and the next start then names the busy port (`8888` or `3000`).

When a Kubernetes cluster is reachable (through `KUBECONFIG` or in-cluster config), `keel serve`:

- overlays live **Flux CD** (`Kustomization`, `HelmRelease`) and **PKO v2** (`Stack`) conditions as `Synced`, `Ready`, `Reconciling`, or `Error`. It shows `Pending` while it is offline.
- opens background `kubectl port-forward` tunnels to **Forgejo** (`--with-forge`, `127.0.0.1:3000` or an ephemeral port) and **Envoy Gateway** (`keel-ingress`, `127.0.0.1:8888` for `https://idp.keel.local:8888`) when it runs on localhost.
- points the `origin` of the working copy (`--repo-dir`) at the Forgejo port-forward and stores the Forgejo token for it in a repository-local Git credential file (`.git/keel-credentials`, mode `0600`, scoped to that origin; never in the remote URL), so `git pull` in `./keel-gitops` works while the server runs. `keel serve` deletes the file and the helper again when it stops (only a killed process, e.g. `kill -9`, leaves them; then delete `.git/keel-credentials` by hand, or run `keel gitops pull`, which replaces and removes it, and stop the orphaned `kubectl port-forward`). To pull while the server is stopped, run `keel gitops pull` (default `--repo-dir ./keel-gitops`): it opens a temporary port-forward and credential for the pull and removes both afterwards, also when the pull fails or is stopped with Ctrl+C, `SIGTERM` or `SIGHUP`.
- trusts the Stage 0 ingress CA from `keel-system/keel-wildcard-tls` for its OIDC calls, and checks the issuer's OIDC discovery document at startup. If it cannot be fetched (typically `idp.keel.local` missing from `/etc/hosts` on this machine), it logs a warning with the cause and the fix, and logins answer `503` (an error page in the browser; `keel auth login` prints it) pointing at that log.
- re-applies the Kyverno `restrict-pulumi-providers` policy from `providers/registry.yaml`. Pulumi's built-in providers, including `kubernetes`, are always allowed.
- starts the preview reconciler, which garbage-collects previews of merged or closed PRs every 60 s.

To run the server inside the cluster instead, see [Running keel-server In-Cluster](../operations/in-cluster-server.md).

### Development Shortcuts (`just`)

- `just serve`: starts `keel serve` against a clean temporary local Git repository.
- `just serve-demo`: rebuilds the UI with `VITE_ENABLE_DEMO=true` and starts `keel serve` with `deploy/catalog/` pre-seeded. Open `http://127.0.0.1:8080/?demo=true` for an unauthenticated preview with a **DEMO DATA** banner. Run `just build-ui` afterwards to restore a production bundle. Production bundles ignore `?demo=true`.

## 4. Authenticate

### Web UI

Open `http://127.0.0.1:8080`, click **Sign in with OIDC**, and sign in with the Rauthy admin username and password printed by `keel bootstrap init`, or with your external OIDC account. Manage users and groups in the Rauthy Admin UI (`https://idp.keel.local:8888/auth/v1/admin`), which is linked from the `rauthy` row in **Topology Map → Deployed Application Releases**.

Tenant access comes from IdP groups named `tenant-<id>` (member) and `tenant-<id>-admin` (admin). Cluster admin comes from `keel-admins`. See [Security & Tenancy](../operations/security-and-tenancy.md#identity--authorization).

### CLI

`keel auth login` uses the RFC 8252 loopback flow. The CLI listens on `127.0.0.1:<random>`, opens your browser, and stores a 1-hour Bearer token (`0600`) in the Keel config directory:

```bash
keel auth login --server http://127.0.0.1:8080   # --no-browser prints the URL instead
keel auth status
export KEEL_SERVER=http://127.0.0.1:8080          # then omit --server
```

## 5. WSL2 + Windows Browser Notes

When `kind` and `keel serve` run inside **WSL2** and you open the GUI in a **Windows** browser:

- Open `http://localhost:8080` or `http://127.0.0.1:8080`, and keep using whichever host you started on. `keel-server` derives the OIDC `redirect_uri` from the request `Host` and sets `keel_pkce` with `SameSite=Lax` (without `Secure` on loopback HTTP), so the PKCE cookie survives the redirect back from Rauthy.
- Add `127.0.0.1 idp.keel.local forgejo.keel.local` to `C:\Windows\System32\drivers\etc\hosts` from an Administrator shell.
- **Forgejo access:** **View PR on Forge** opens Forgejo through the port-forward. When both `--with-forge` and in-cluster Rauthy are used, Stage 0 registers a Forgejo OAuth source named `rauthy`, so **Sign in with rauthy** works at `https://forgejo.keel.local:8888`. You can also sign in as the Stage 0 admin user `keel`:
  ```bash
  kubectl -n keel-system get secret keel-forgejo-admin -o jsonpath='{.data.password}' | base64 -d
  ```
- The Stage 0 Forgejo release uses `persistence.enabled=false` (ephemeral SQLite). Restarting the Forgejo pod resets its database.

## 6. Break-Glass Recovery

If the management cluster's add-ons or the Git forge are broken while the cluster itself is still reachable, re-apply the escrowed Stage 0 state from the in-cluster S3:

```bash
kubectl -n keel-system port-forward svc/s3-state-backend-seaweedfs-s3 8333:8333 &
secret=s3-state-backend-seaweedfs-s3-secret
export AWS_ACCESS_KEY_ID="$(kubectl -n keel-system get secret $secret -o jsonpath='{.data.admin_access_key_id}' | base64 -d)"
export AWS_SECRET_ACCESS_KEY="$(kubectl -n keel-system get secret $secret -o jsonpath='{.data.admin_secret_access_key}' | base64 -d)"
keel bootstrap recover --s3-endpoint http://127.0.0.1:8333 --cluster-name keel-mgmt --dry-run
keel bootstrap recover --s3-endpoint http://127.0.0.1:8333 --cluster-name keel-mgmt
```

The dry run currently lists only `stage0-control-plane-<cluster>`; the real run also recovers the other `control-plane*` stacks in the escrow (for example Forgejo and Rauthy). The full runbook is in [Break-Glass Recovery](../operations/break-glass-recovery.md).

## 7. Teardown

Stop `keel serve` with Ctrl+C, then delete the clusters and the local state:

```bash
kind delete cluster --name workload-dev     # any workload kind clusters you created
kind delete cluster --name keel-mgmt
rm -rf ./keel-gitops ./keel-gitops.git ./keel-gitops-tenant-repos ~/.config/keel/stage0/keel-mgmt
```

If you keep the Stage 0 state directory or the bare repository, a later bootstrap with the same names reuses them, including the old Git history. To remove a single stack or app instead, click **Delete** on it in the web UI (or run `keel infra destroy <stack> --tenant <id>` / `keel app delete <release> --tenant <id>`) and merge the removal PR (see [Provisioning Workflow](provisioning.md#6-edit-reconcile-or-delete-deployed-resources)).
