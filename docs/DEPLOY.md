# Run smortbox on your own server

This sets up the smortbox node server with Firecracker microVMs. It takes about 15 minutes.

## What you need

- A Debian or Ubuntu server that you control, x86_64 or arm64
- KVM: `ls /dev/kvm` must find it. Dedicated servers usually have it. A cloud VM needs nested
  virtualization, which some providers don't offer.
- At least 4 CPUs, 8 GB of memory and 30 GB of free disk
- A domain name, if you want to reach it from other machines

Use a server that does nothing else important. smortbox is an experiment.

## Install

```sh
sudo apt update
sudo apt install -y build-essential curl docker.io e2fsprogs git iptables musl-tools nftables openssl util-linux
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && . "$HOME/.cargo/env"

git clone https://github.com/smolboon/smortbox && cd smortbox/rust
cargo build --release -p smortbox
rustup target add "$(uname -m)-unknown-linux-musl"
cargo build --release -p smortbox-agent --target "$(uname -m)-unknown-linux-musl"
sudo ../deploy/install.sh
```

Docker is only used to build sandbox images. The installer checks the checksums of everything it
downloads, creates a `smortbox` user, and starts two services: `smortbox-network` and `smortbox`.

### Install a download instead

If there's a [release](https://github.com/smolboon/smortbox/releases), you don't need Rust. Take the file for
your processor (`uname -m` shows which) and its `.sha256` file, and then:

```sh
sudo apt install -y curl docker.io e2fsprogs iptables nftables openssl util-linux
sha256sum -c "smortbox-linux-$(uname -m).tar.gz.sha256"
tar xzf "smortbox-linux-$(uname -m).tar.gz" && cd "smortbox-linux-$(uname -m)"
sudo ./deploy/install.sh
```

The arm64 download is built automatically, but hasn't been tested on a real arm64 server yet.

### Try it

```sh
export SMORTBOX_API_KEY=$(sudo sed -n 's/^SMORTBOX_API_KEY=//p' /etc/smortbox/smortbox.env)
id=$(smortbox create --name hello)
smortbox exec "$id" python3 -c 'print(6 * 7)'
smortbox rm "$id"
```

### Make copying faster

With the usual ext4, copying a sandbox really copies its disk. XFS can share the content instead. In
[our measurements](../README.md#how-fast-is-it), copying was about three times as fast with it, and creating a sandbox
took a quarter less time.

If your server doesn't use XFS, give smortbox a disk of its own in a file. Do this **before the first install**, with
as many GB as you want to give it:

```sh
sudo apt install -y xfsprogs
sudo install -m 600 /dev/null /var/lib/smortbox.xfs
sudo fallocate -l 40G /var/lib/smortbox.xfs
sudo mkfs.xfs -K -m reflink=1 /var/lib/smortbox.xfs
sudo mkdir /var/lib/smortbox
echo '/var/lib/smortbox.xfs /var/lib/smortbox xfs loop,nofail 0 0' | sudo tee -a /etc/fstab
sudo mount /var/lib/smortbox
```

The file takes all of its space right away, so the real disk can't run out later. Only root can read it, because it has
the data and secrets of all sandboxes.

## Open it to other machines

smortbox only listens on `127.0.0.1`, so nothing outside can reach it yet.

- **Just for you:** use an SSH tunnel, `ssh -L 8080:127.0.0.1:8080 your-server`, and open
  <http://127.0.0.1:8080>.
- **With a domain:** put [Caddy](https://caddyserver.com/docs/install) in front. It gets a TLS
  certificate by itself. Point your domain at the server, open ports 80 and 443, and use this as
  `/etc/caddy/Caddyfile`:

  ```
  sandboxes.example.com {
    reverse_proxy 127.0.0.1:8080
  }
  ```

  Then tell smortbox about the address, or the website will refuse it:

  ```sh
  echo 'SMORTBOX_PUBLIC_URL=https://sandboxes.example.com' | sudo tee -a /etc/smortbox/smortbox.env
  sudo systemctl restart smortbox
  ```

  From other machines, set `SMORTBOX_URL=https://sandboxes.example.com` for the command line.

### Links to web servers in sandboxes

Links work on the server itself without any setup, because browsers send `*.localhost` to their own
machine. This also works through an SSH tunnel to the same port.

To open links from anywhere, give them **a domain of their own**, such as `example-previews.com`. Sandbox
pages aren't trusted, so don't use a domain that has your other websites on it.

1. Point `*.example-previews.com` at the server.
2. Get one wildcard certificate for all links. Caddy does this through your DNS provider, with
   [a plugin](https://caddyserver.com/docs/automatic-https#dns-challenge) for it. With Cloudflare, run
   `sudo caddy add-package github.com/caddy-dns/cloudflare`, and add this to the Caddyfile:

   ```
   *.example-previews.com {
     tls {
       dns cloudflare YOUR_API_TOKEN
     }
     reverse_proxy 127.0.0.1:8080
   }
   ```

   **Don't get a certificate per link.** Every certificate is listed publicly, so anyone could find your
   secret links.
3. Tell smortbox, and restart it:

   ```sh
   echo 'SMORTBOX_PREVIEW_URL=https://example-previews.com' | sudo tee -a /etc/smortbox/smortbox.env
   sudo systemctl restart smortbox
   ```

Never forward port 8080 directly. The API key would cross the internet unencrypted.

## Settings

Change `/etc/smortbox/smortbox.env`, then run
`sudo systemctl restart smortbox-network smortbox`. **A restart stops all running sandboxes.** Paused ones stay.

| Setting | Default | Meaning |
|---|---|---|
| `SMORTBOX_API_KEY` | made by the installer | The admin key, at least 32 characters |
| `SMORTBOX_MAX_SANDBOXES` | 5 | Sandboxes at once |
| `SMORTBOX_CPUS` | all | CPUs to sell to sandboxes |
| `SMORTBOX_MEMORY_MB` | all | Memory to sell to sandboxes |
| `SMORTBOX_CPU_OVERSELL` | 4 | How many times each CPU is sold |
| `SMORTBOX_MEMORY_OVERSELL` | 1.5 | How many times the memory is sold. 1 turns overselling off. |
| `SMORTBOX_MIN_FREE_MEMORY_MB` | 512 | New sandboxes are refused below this much free memory |
| `SMORTBOX_MAX_SAVED` | 10 | Paused sandboxes and snapshots together |
| `SMORTBOX_PUBLIC_URL` | none | The address of the website for other machines |
| `SMORTBOX_PREVIEW_URL` | `http://preview.localhost:8080` | [Links to web servers](#links-to-web-servers-in-sandboxes) get addresses below this one |
| `SMORTBOX_PORT` | 8080 | The port on `127.0.0.1` |
| `SMORTBOX_BACKEND` | `fake` | `firecracker`, `docker` or `fake`. The installer sets `firecracker`. |
| `SMORTBOX_DATA` | `/var/lib/smortbox` | The kernel, images and disks |
| `SMORTBOX_DB` | `smortbox.db` | The database file |
| `SMORTBOX_AGENT` | `/usr/local/bin/smortbox-agent` | The agent binary, for the Docker backend. The installer doesn't put it there, so [set it yourself](#without-kvm). |

### Choosing how much to oversell

A microVM only takes memory when something inside uses it, so idle sandboxes cost much less than
they were promised. With 16 GB and a ratio of 1.5, smortbox promises up to 24 GB.

- **CPU** is safe to oversell. When everyone is busy, sandboxes just run slower.
- **Memory** is not. If sandboxes really use more than the server has, Linux stops one of them. It
  becomes `failed` and its files are lost. The server itself is protected.
- **Disk** isn't limited by a setting. Each sandbox can grow to 4 GB, so keep
  `4 GB x SMORTBOX_MAX_SANDBOXES` free. Each paused sandbox or snapshot takes up to its memory plus its
  disk. Saving is refused if it would leave less than 1 GB free.

Pausing idle sandboxes frees all of their CPU and memory, so it's the safest way to fit more on a server.

Start with the defaults, watch `free -m` while your real work runs, and raise the ratio slowly.

## Look after it

| Task | Command |
|---|---|
| See what's happening | `journalctl -u smortbox -f` |
| Upgrade | `git pull`, build again, then `sudo ../deploy/install.sh`. [Rebuild your own images](EXTENDING.md#add-an-image) too, because they contain the agent. Paused sandboxes and snapshots may not load anymore if Firecracker's version changed, so copy important files out first. |
| Change the API key | Edit `/etc/smortbox/smortbox.env`, then restart |
| Back up | Copy `/etc/smortbox/smortbox.env`. Sandboxes are temporary and aren't backed up. |

To remove smortbox and **all its sandboxes and images**:

```sh
sudo systemctl disable --now smortbox smortbox-network
sudo nft delete table inet smortbox
sudo rm -r /etc/smortbox /var/lib/smortbox /usr/local/lib/smortbox
sudo rm /usr/local/bin/smortbox /usr/local/bin/firecracker /etc/systemd/system/smortbox*.service \
  /etc/udev/rules.d/99-smortbox-kvm.rules
sudo userdel smortbox
```

Restart the server afterwards to remove the network devices. If you [made a disk for smortbox](#make-copying-faster), run
`sudo systemctl stop smortbox && sudo umount /var/lib/smortbox` before all of this. Afterwards, remove
`/var/lib/smortbox.xfs` and its line in `/etc/fstab`.

## If something goes wrong

| Problem | What to do |
|---|---|
| `/dev/kvm is missing` | Turn on virtualization in the BIOS, or nested virtualization at your cloud provider |
| `the VM stopped while booting` | The message ends with the VM's last output. Check that there's free memory and disk. |
| `the server doesn't have enough free memory left` | Delete sandboxes, or lower `SMORTBOX_MIN_FREE_MEMORY_MB` |
| Sandboxes have no internet | `systemctl status smortbox-network`, and check that no other firewall blocks forwarded traffic |

## Without KVM

On a Linux machine with Docker, you can run sandboxes as containers. They share the machine's
kernel and can reach its network, so **don't use this for code you don't trust**.

Build smortbox as in [Install](#install), without the last step, which runs the installer. Then, from the
top folder of the repository:

```sh
deploy/build-image.sh default images/default
export SMORTBOX_API_KEY=$(openssl rand -hex 32) SMORTBOX_BACKEND=docker
export SMORTBOX_AGENT=$PWD/rust/target/$(uname -m)-unknown-linux-musl/release/smortbox-agent
rust/target/release/smortbox
```

If Docker says `permission denied`, run `sudo usermod -aG docker "$USER"` and sign in again.
