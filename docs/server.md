# Running a mailbox server

With a server, two people can work together although their computers are never switched on at the same time. It keeps the encrypted changes until all devices have them, and it can read none of them. Nobody needs one: without a server, everything works between the devices.

**Until now, the app cannot use a server yet.** `frt-server check` does the same as two devices, so you can already install and test one.

**What it needs:** Linux 6.12 or newer on x86-64, for example Debian 13 or Ubuntu 26.04, and one open port. A small computer is enough. The storage is up to you, 10 GB per account unless you choose something else.

| | Computer at the office | Rented computer |
| --- | --- | --- |
| Who can use it | Devices in the same network. From outside only with an open port in the router | Everybody to whom you give a code |
| The setting `name` | Can stay empty | The public address or name of the computer |
| Firewall | Port 4433, UDP | Port 4433, UDP, often also in the web page of the provider |

## 1. Install

Unpack the download:

```sh
tar xzf frt-server-x86_64.tar.gz
cd frt-server-x86_64
```

Write into `frt-server.conf` under which **name** or address devices reach this computer, for example `name = box.example.com` or `name = 203.0.113.5`. At the office it can stay empty. Everything else has a default.

Then choose one of three ways.

### As a service

Starts with the computer and is updated most easily.

```sh
sudo install -m 0755 frt-server /usr/local/bin/
sudo install -m 0644 frt-server.conf /etc/
sudo install -m 0644 frt-server.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now frt-server
```

Create an account. This prints its code, as text and as a picture:

```sh
sudo frt-server account new --config /etc/frt-server.conf
```

### As a container

With `podman` instead of `docker`, the commands are the same.

```sh
docker build -t frt-server -f Containerfile .
docker run -d --name frt-server --restart unless-stopped \
  -p 4433:4433/udp -v frt-server:/var/lib/frt-server frt-server
docker exec frt-server frt-server account new --config /etc/frt-server.conf
```

The last command creates an account and prints its code. **Here, `name` must not stay empty,** not even at the office, because the server only sees the address of the container. If you have changed the settings, build again and do the same as for an [update](#5-update).

### Only the program

To try it out. It runs until you press Ctrl+C.

```sh
./frt-server run --data-dir ./data
```

The first start creates an account and prints its code. To set the name, add `--name`.

## 2. The code

Whoever has the code can register spaces on your server, so **send it only to the person for whom it is**. Create one account for each team. The server does not keep the code: if it is lost, create another account and remove the old one.

## 3. Check

On another computer, best in another network, unpack the download as well. Then start the check and paste the code:

```sh
./frt-server check
```

It does what two devices do: one brings a change and goes, the other one collects it. If it ends with `The server works`, it does.

| It says | Cause |
| --- | --- |
| `cannot reach the server` … `no answer` | The port is closed in the firewall or not forwarded in the router. It is **UDP**, and not TCP. Or the address is wrong: the check shows it |
| `cannot reach the server` … `failed to lookup` | The `name` is not known. Until it is, use the address |
| `does not accept the account` | The account was removed, or the code belongs to an older installation |

If you correct `name`, restart the server and create a new account, because the code contains the address.

## 4. Look after it

The commands below are for the service. In a container, write `docker exec frt-server` instead of `sudo`.

```sh
sudo frt-server account list   --config /etc/frt-server.conf
sudo frt-server account limit  <account> --max-bytes 20000000000 --config /etc/frt-server.conf
sudo frt-server account remove <account> --config /etc/frt-server.conf
```

`remove` shows what will be deleted and asks. In a container, it needs `docker exec -it`.

**Settings** are in `/etc/frt-server.conf`, each with an explanation. They count after `sudo systemctl restart frt-server`.

**Messages** of the service: `journalctl -u frt-server`. If it can no longer save anything, for example because the disk is full, it says so there, ends, and starts again every 2 seconds until it can. Nothing is lost: devices keep what they could not send.

**Large teams:** a space with 1,000 devices, all behind one router, needs no other settings. With all of them connected, the server uses less than 300 MB of memory. If several large teams are behind one router, or one account has more than 1,000 devices, add these lines to the settings, with two connections for each device:

```text
fair_use_max_conns_per_ip = 4000
fair_use_max_open_connections = 4000
```

### Monitoring

With `monitoring_port = 9464`, the server shows numbers in the format of Prometheus at `http://127.0.0.1:9464/metrics`. Only programs on the same computer can read them. In a container, that means only programs in the same container, unless it runs with `--network host`.

| Number | Worth a look if |
| --- | --- |
| `frt_server_devices_connected`, `frt_server_devices_registered` | Nobody is connected although people work |
| `frt_server_stored_bytes`, `frt_server_pieces`, `frt_server_spaces`, `frt_server_accounts` | The disk gets full |
| `frt_server_oldest_piece_age_seconds` | Close to 30 days (2,592,000): a device has not collected anything for a long time. After 30 days, the server deletes the piece |
| `frt_server_refused_total`, with the reason | It grows quickly: somebody tries something, or a limit is too small |
| `frt_server_account_stored_bytes`, `…_limit_bytes`, `…_spaces` | An account reaches its limit. The server then deletes the oldest changes first |

An account appears there only as a number. `account list` shows which account it is.

## 5. Update

Stop, replace, start. Devices notice the interruption, wait for a random time of up to 30 seconds and connect again. Nothing is lost: a device sends again what the server has not confirmed.

```sh
sudo systemctl stop frt-server
sudo install -m 0755 frt-server /usr/local/bin/
sudo systemctl start frt-server
```

In a container:

```sh
docker build -t frt-server -f Containerfile .
docker stop frt-server
docker rm frt-server
```

and then the same `docker run` as at the beginning. The data stays in the volume `frt-server`.

**During development,** a new version may not be able to read the folder of the old one. If the server does not start after an update, empty the folder, and proceed as if the disk was lost.

## 6. Backup

**You need none.** The server only has copies of what the devices have themselves. It is not the only place for anything.

If the disk is lost, install the server again. It then has a new key, so it is a new server for the devices: create new accounts, and the owner of each space enters the new server. The devices then bring what is missing.

**Do not copy the folder back from an old backup.** The server would have old lists of devices, and a device that was removed since then could be on them.

## 7. What you get to know about others

You see which devices share a space, when, how much and from which addresses, but no contents. [What a server sees and keeps](server_privacy.md) explains it for the people who use your server. Give them that page. If you run a server for others, the law may ask more of you.

## 8. Remove

```sh
sudo systemctl disable --now frt-server
sudo rm -r /var/lib/private/frt-server /var/lib/frt-server
sudo rm /etc/systemd/system/frt-server.service /etc/frt-server.conf /usr/local/bin/frt-server
```

In a container: `docker rm -f frt-server` and `docker volume rm frt-server`. Nobody loses anything that has reached another device.
