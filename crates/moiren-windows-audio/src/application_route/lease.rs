#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Console,
    Multimedia,
}

impl Role {
    pub(super) const ALL: [Self; 2] = [Self::Console, Self::Multimedia];
}

pub(super) type Preference = Option<Vec<u16>>;

pub(super) trait Policy {
    type Error;

    fn read(&self, role: Role) -> Result<Preference, Self::Error>;
    fn write(&self, role: Role, value: &Preference) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ChangeError<E> {
    Read(Role, E),
    Write(Role, E),
    PreferenceChanged(Role),
    WriteNotObserved(Role),
    RestoreReadback {
        role: Role,
        write: Option<E>,
        read: E,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Restored {
    Verified,
    AlreadyPrior,
    ExternalChangePreserved,
}

pub(super) struct Lease {
    sink: Preference,
    prior: [Preference; Role::ALL.len()],
    pending: [bool; Role::ALL.len()],
}

impl Lease {
    pub(super) fn snapshot<P: Policy>(
        policy: &P,
        sink: Vec<u16>,
    ) -> Result<Self, ChangeError<P::Error>> {
        Ok(Self {
            sink: Some(sink),
            prior: [
                Self::read(policy, Role::Console)?,
                Self::read(policy, Role::Multimedia)?,
            ],
            pending: [false; Role::ALL.len()],
        })
    }

    fn read<P: Policy>(policy: &P, role: Role) -> Result<Preference, ChangeError<P::Error>> {
        policy
            .read(role)
            .map_err(|error| ChangeError::Read(role, error))
    }

    pub(super) fn apply<P: Policy>(&mut self, policy: &P) -> Result<(), ChangeError<P::Error>> {
        for role in Role::ALL {
            let index = role as usize;
            let current = Self::read(policy, role)?;
            if current != self.prior[index] {
                return Err(ChangeError::PreferenceChanged(role));
            }
            if current != self.sink {
                // A failing native call can still have written the preference.
                self.pending[index] = true;
                policy
                    .write(role, &self.sink)
                    .map_err(|error| ChangeError::Write(role, error))?;
                if !self.matches(policy, role)? {
                    return Err(ChangeError::WriteNotObserved(role));
                }
            }
        }
        for role in Role::ALL {
            if !self.matches(policy, role)? {
                return Err(ChangeError::WriteNotObserved(role));
            }
        }
        Ok(())
    }

    pub(super) fn matches<P: Policy>(
        &self,
        policy: &P,
        role: Role,
    ) -> Result<bool, ChangeError<P::Error>> {
        Ok(Self::read(policy, role)? == self.sink)
    }

    pub(super) fn pending_roles(&self) -> impl Iterator<Item = Role> + '_ {
        Role::ALL
            .into_iter()
            .filter(|&role| self.pending[role as usize])
    }

    pub(super) fn abandon(&mut self) {
        self.pending.fill(false);
    }

    pub(super) fn restore<P: Policy>(
        &mut self,
        policy: &P,
        mut resolved: impl FnMut(Role, Restored),
    ) -> Vec<ChangeError<P::Error>> {
        let mut failures = Vec::new();
        for role in Role::ALL.into_iter().rev() {
            let index = role as usize;
            if self.pending[index] {
                match self.restore_role(policy, role) {
                    Ok(outcome) => {
                        self.pending[index] = false;
                        resolved(role, outcome);
                    }
                    Err(error) => failures.push(error),
                }
            }
        }
        failures
    }

    fn restore_role<P: Policy>(
        &self,
        policy: &P,
        role: Role,
    ) -> Result<Restored, ChangeError<P::Error>> {
        // The ABI has no compare-and-set. Leave a different value alone.
        let prior = &self.prior[role as usize];
        let current = Self::read(policy, role)?;
        if current == *prior {
            return Ok(Restored::AlreadyPrior);
        }
        if current != self.sink {
            return Ok(Restored::ExternalChangePreserved);
        }
        // Even a failed setter can have changed the slot. Read back before
        // deciding whether recovery is owed or an external choice was made.
        let write = policy.write(role, prior);
        match policy.read(role) {
            Ok(value) if value == *prior => Ok(Restored::Verified),
            Ok(value) if value != self.sink => Ok(Restored::ExternalChangePreserved),
            Ok(_) => Err(match write {
                Ok(()) => ChangeError::WriteNotObserved(role),
                Err(error) => ChangeError::Write(role, error),
            }),
            Err(read) => Err(ChangeError::RestoreReadback {
                role,
                write: write.err(),
                read,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    fn pref(value: &str) -> Preference {
        Some(value.encode_utf16().collect())
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Fault {
        Read,
        Write,
    }

    #[derive(Debug)]
    enum WriteOutcome {
        Success,
        Fail,
        ChangeThenFail,
        Ignore,
    }

    struct Fake {
        values: RefCell<[Preference; 2]>,
        failed_reads: RefCell<Vec<Role>>,
        outcomes: RefCell<VecDeque<WriteOutcome>>,
        writes: RefCell<Vec<Role>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                values: RefCell::new([pref("original-console"), None]),
                failed_reads: RefCell::default(),
                outcomes: RefCell::default(),
                writes: RefCell::default(),
            }
        }

        fn replace(&self, role: Role, value: Preference) {
            self.values.borrow_mut()[role as usize] = value;
        }

        fn with_outcomes(self, outcomes: impl IntoIterator<Item = WriteOutcome>) -> Self {
            self.outcomes.borrow_mut().extend(outcomes);
            self
        }
    }

    impl Policy for Fake {
        type Error = Fault;

        fn read(&self, role: Role) -> Result<Preference, Fault> {
            if self.failed_reads.borrow().contains(&role) {
                return Err(Fault::Read);
            }
            Ok(self.values.borrow()[role as usize].clone())
        }

        fn write(&self, role: Role, value: &Preference) -> Result<(), Fault> {
            self.writes.borrow_mut().push(role);
            match self.outcomes.borrow_mut().pop_front() {
                None | Some(WriteOutcome::Success) => self.replace(role, value.clone()),
                Some(WriteOutcome::Fail) => return Err(Fault::Write),
                Some(WriteOutcome::ChangeThenFail) => {
                    self.replace(role, value.clone());
                    return Err(Fault::Write);
                }
                Some(WriteOutcome::Ignore) => {}
            }
            Ok(())
        }
    }

    fn snapshot(fake: &Fake) -> Lease {
        Lease::snapshot(fake, "sink".encode_utf16().collect()).unwrap()
    }

    #[test]
    fn restore_recovers_distinct_prior_values_including_no_override() {
        let fake = Fake::new();
        let original = fake.values.borrow().clone();
        let mut lease = snapshot(&fake);
        lease.apply(&fake).unwrap();
        assert_eq!(*fake.values.borrow(), [pref("sink"), pref("sink")]);
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), original);
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(fake.writes.borrow().len(), 4);
    }

    #[test]
    fn a_snapshot_read_error_leaves_all_preferences_untouched() {
        let fake = Fake::new();
        fake.failed_reads.borrow_mut().push(Role::Multimedia);
        assert!(matches!(
            Lease::snapshot(&fake, vec![1]),
            Err(ChangeError::Read(Role::Multimedia, Fault::Read))
        ));
        assert!(fake.writes.borrow().is_empty());
    }

    #[test]
    fn rollback_checks_a_failing_write_that_might_already_have_taken_effect() {
        let fake = Fake::new().with_outcomes([WriteOutcome::Success, WriteOutcome::ChangeThenFail]);
        let original = fake.values.borrow().clone();
        let mut lease = snapshot(&fake);
        assert_eq!(
            lease.apply(&fake),
            Err(ChangeError::Write(Role::Multimedia, Fault::Write))
        );
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), original);
    }

    #[test]
    fn restore_skips_preferences_changed_by_others_and_ones_it_did_not_write() {
        let fake = Fake::new();
        fake.replace(Role::Console, pref("sink"));
        let mut lease = snapshot(&fake);
        lease.apply(&fake).unwrap();
        fake.replace(Role::Multimedia, pref("external"));
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), [pref("sink"), pref("external")]);
        assert_eq!(*fake.writes.borrow(), [Role::Multimedia]);
    }

    #[test]
    fn a_concurrent_change_before_apply_is_preserved() {
        let fake = Fake::new();
        let mut lease = snapshot(&fake);
        fake.replace(Role::Multimedia, pref("external"));
        assert_eq!(
            lease.apply(&fake),
            Err(ChangeError::PreferenceChanged(Role::Multimedia))
        );
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(
            *fake.values.borrow(),
            [pref("original-console"), pref("external")]
        );
    }

    #[test]
    fn a_successful_write_with_no_readback_is_not_accepted() {
        let fake = Fake::new().with_outcomes([WriteOutcome::Ignore]);
        let mut lease = snapshot(&fake);
        assert_eq!(
            lease.apply(&fake),
            Err(ChangeError::WriteNotObserved(Role::Console))
        );
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.writes.borrow(), [Role::Console]);
    }

    #[test]
    fn failing_restore_is_retryable_and_does_not_skip_other_roles() {
        let fake = Fake::new().with_outcomes([
            WriteOutcome::Success,
            WriteOutcome::Success,
            WriteOutcome::Fail,
        ]);
        let mut lease = snapshot(&fake);
        lease.apply(&fake).unwrap();
        assert_eq!(
            lease.restore(&fake, |_, _| {}),
            [ChangeError::Write(Role::Multimedia, Fault::Write)]
        );
        assert_eq!(
            *fake.values.borrow(),
            [pref("original-console"), pref("sink")]
        );
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), [pref("original-console"), None]);
    }

    #[test]
    fn a_restore_set_error_is_resolved_if_readback_confirms_the_prior_override() {
        let fake = Fake::new().with_outcomes([
            WriteOutcome::Success,
            WriteOutcome::Success,
            WriteOutcome::ChangeThenFail,
        ]);
        let mut lease = snapshot(&fake);
        lease.apply(&fake).unwrap();
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), [pref("original-console"), None]);
    }

    #[test]
    fn failed_rollback_is_retried_without_taking_a_new_snapshot() {
        let fake = Fake::new().with_outcomes([
            WriteOutcome::Success,
            WriteOutcome::ChangeThenFail,
            WriteOutcome::Fail,
        ]);
        let mut lease = snapshot(&fake);
        assert!(lease.apply(&fake).is_err());
        assert!(!lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(
            *fake.values.borrow(),
            [pref("original-console"), pref("sink")]
        );
        assert!(lease.restore(&fake, |_, _| {}).is_empty());
        assert_eq!(*fake.values.borrow(), [pref("original-console"), None]);
    }
}
