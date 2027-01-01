# Changed for FRT

This is `netwatch` 0.20.3, which iroh uses to notice changes of the network. One number is different, in
`src/netmon/actor.rs`: it looks at the clock every hour instead of every 15 seconds.

That look is meant to notice sleep. But on Linux its clock stands still while the computer sleeps, so it
never does, and FRT has `crates/frt-net/src/wake.rs` for it. Each look woke up the computer up to three
times. On phones, `netwatch` itself uses one hour for the same reason.

With a new version of iroh, copy the version that it needs again, and change the number again. The tests of
`netwatch` are not copied.

---

`netwatch` is by the n0 team, from <https://github.com/n0-computer/net-tools>, under MIT or Apache 2.0.
