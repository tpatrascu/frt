# What a mailbox server sees and keeps

A mailbox server keeps the changes of your space until all devices have them. It cannot read them. But whoever runs it can see some things. This page lists them.

## It cannot see

- **The contents of your space:** texts, titles, files, and which apps you use. Your devices encrypt them before they send them, and the server has no key.
- **Names:** of persons, spaces or apps.
- **Who wrote a change.** It sees which device brought it, and that can be a different one.

## It sees and keeps

| What | How long |
| --- | --- |
| **The encrypted changes,** how large they are, when they arrived, and from which device | Until all devices of the space have collected them, at most 30 days |
| **The list of devices of each space.** A device is a key here, a long number. So the server knows **which devices share a space,** and how many there are | As long as the space uses the server |
| **How far each device has collected the changes.** From this the server knows when it may delete them | As long as the device is on the list |
| **Connections:** the IP address and port, the key of the device, the account, the beginning and the end. An IP address often tells the town or the company | **30 days.** Whoever runs the server can choose another time |
| **New accounts and lists of devices:** when they were registered, and from which address | As long as connections |
| **Amounts per account and day:** requests, pieces and bytes | 30 days |
| **The account:** its key, its limits, and a contact address if you gave one | Until the account is removed |

The connections are in files of their own, and not in the database with the encrypted changes.

**The key of an account is different on each server.** So two servers cannot compare which customers they share. The keys of your devices are the same everywhere.

## What can be concluded from that

- **When you work,** because your devices connect and send something.
- **Who works together,** because their devices are on the same list.
- **Roughly where you are,** from the IP address.

It cannot be concluded what you work on.

## What a server can do wrong

- **It can lose, delay or hold back changes.** Your devices notice, because changes have numbers, and bring each other what is missing as soon as two of them meet.
- **It cannot change or invent any.** Each one has a signature that your devices check.

## If you do not want that

- **You do not need a server.** Everything works between your devices. Without a server, two of them have to be switched on at the same time.
- **You can run one yourself,** see [running a server](server.md). Then only you see all this.
