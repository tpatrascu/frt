//! Verification tests ensuring `profiles.rs` stays clean, duplicate-free, well-documented, and
//! synchronized with `specs/frt_sandbox.md#5`.

use std::collections::HashSet;

use crate::profiles::{
    Profile, SyscallRule, profile_entries, render_profile_markdown, unconditional_allow_count,
};

#[test]
fn all_profiles_have_unique_syscalls_and_non_empty_reasons() {
    for profile in [
        Profile::App,
        Profile::AppJit,
        Profile::Store,
        Profile::Server,
        Profile::Ui,
        Profile::Sync,
    ] {
        let entries = profile_entries(profile);
        let mut seen_nrs = HashSet::new();
        let mut seen_names = HashSet::new();
        for e in &entries {
            assert!(
                !e.name.trim().is_empty(),
                "empty syscall name in {profile:?}"
            );
            assert!(
                !e.reason.trim().is_empty(),
                "syscall `{}` in {profile:?} is missing a reason",
                e.name
            );
            assert!(
                seen_nrs.insert(e.nr),
                "duplicate syscall number {} (`{}`) in {profile:?}",
                e.nr,
                e.name
            );
            assert!(
                seen_names.insert(e.name),
                "duplicate syscall name `{}` in {profile:?}",
                e.name
            );
        }
    }
}

#[test]
fn app_profile_matches_exact_54_unconditional_syscalls() {
    assert_eq!(unconditional_allow_count(Profile::App), 54);
    assert_eq!(unconditional_allow_count(Profile::AppJit), 54);

    // Dangerous syscalls that must NEVER appear as Allow in App, AppJit, or Store.
    let never_allow_in_any = [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_ioctl,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_io_uring_setup,
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_kill,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_getfd,
        libc::SYS_keyctl,
        libc::SYS_userfaultfd,
        libc::SYS_seccomp,
    ];
    for profile in [Profile::App, Profile::AppJit, Profile::Store, Profile::Ui] {
        let entries = profile_entries(profile);
        for nr in never_allow_in_any {
            assert!(
                !entries
                    .iter()
                    .any(|e| e.nr == nr as u32 && e.rule == SyscallRule::Allow),
                "forbidden syscall {nr} was allowed in {profile:?}"
            );
        }
    }

    // App and AppJit must additionally never allow sendmsg or memfd_create.
    for profile in [Profile::App, Profile::AppJit] {
        let entries = profile_entries(profile);
        for nr in [libc::SYS_sendmsg, libc::SYS_memfd_create] {
            assert!(
                !entries
                    .iter()
                    .any(|e| e.nr == nr as u32 && e.rule == SyscallRule::Allow),
                "syscall {nr} must not be allowed in {profile:?}"
            );
        }
    }

    // The sync service has UDP, but nothing of the above without a check of the arguments, and no
    // way to share memory or to accept connections.
    let sync = profile_entries(Profile::Sync);
    let sync_allows = |nr: i64| {
        let mut entries = sync.iter();
        entries.any(|e| e.nr == nr as u32 && e.rule == SyscallRule::Allow)
    };
    let used_for_udp = [libc::SYS_bind, libc::SYS_connect];
    let others = never_allow_in_any.iter().copied();
    for nr in others.filter(|nr| !used_for_udp.contains(nr)).chain([
        libc::SYS_accept4,
        libc::SYS_memfd_create,
        libc::SYS_execveat,
        libc::SYS_prctl,
        libc::SYS_link,
        libc::SYS_symlink,
    ]) {
        assert!(!sync_allows(nr), "syscall {nr} must not be allowed in Sync");
    }

    // Server must never unconditionally allow program execution, memfd_create, socketpair, ioctl,
    // ptrace, namespaces, or unrestricted socket/prctl.
    let server_entries = profile_entries(Profile::Server);
    for nr in [
        libc::SYS_execve,
        libc::SYS_execveat,
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_kill,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_io_uring_setup,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_getfd,
        libc::SYS_keyctl,
        libc::SYS_userfaultfd,
        libc::SYS_seccomp,
        libc::SYS_ioctl,
        libc::SYS_socketpair,
        libc::SYS_memfd_create,
        libc::SYS_socket,
        libc::SYS_prctl,
    ] {
        assert!(
            !server_entries
                .iter()
                .any(|e| e.nr == nr as u32 && e.rule == SyscallRule::Allow),
            "forbidden or restricted syscall {nr} was unconditionally allowed in Profile::Server"
        );
    }
}

#[test]
fn generated_profile_markdown_contains_every_entry() {
    for profile in [
        Profile::App,
        Profile::AppJit,
        Profile::Store,
        Profile::Server,
        Profile::Ui,
        Profile::Sync,
    ] {
        let md = render_profile_markdown(profile);
        assert!(md.contains(&format!("Profile `{}`", profile.as_str())));
        for e in profile_entries(profile) {
            let needle = format!("| {} | `{}` |", e.nr, e.name);
            assert!(
                md.contains(&needle),
                "rendered markdown for {profile:?} missing `{needle}`"
            );
            assert!(
                md.contains(e.reason),
                "rendered markdown for {profile:?} missing reason for `{}`",
                e.name
            );
        }
    }
}

#[test]
fn the_ui_service_has_only_five_calls_more_than_an_app() {
    let allowed = |profile| -> HashSet<&str> {
        let entries = profile_entries(profile).into_iter();
        let allowed = entries.filter(|e| e.rule == SyscallRule::Allow);
        allowed.map(|e| e.name).collect()
    };
    let (app, ui) = (allowed(Profile::App), allowed(Profile::Ui));
    let more: HashSet<_> = ui.difference(&app).copied().collect();
    assert_eq!(
        more,
        HashSet::from([
            "sendmsg",
            "memfd_create",
            "ftruncate",
            "pipe2",
            "epoll_pwait"
        ])
    );
    // It runs no program after it has locked itself.
    let names = profile_entries(Profile::Ui);
    assert!(
        !names
            .iter()
            .any(|e| ["execve", "seccomp"].contains(&e.name))
    );
}
