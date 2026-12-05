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
    Policy(E),
    PreferenceChanged(Role),
    WriteNotObserved(Role),
}

pub(super) struct Lease {
    sink: Preference,
    prior: [Preference; Role::ALL.len()],
    pending: [bool; Role::ALL.len()],
}

impl Lease {
    pub(super) fn snapshot<P: Policy>(policy: &P, sink: Vec<u16>) -> Result<Self, P::Error> {
        Ok(Self {
            sink: Some(sink),
            prior: [policy.read(Role::Console)?, policy.read(Role::Multimedia)?],
            pending: [false; Role::ALL.len()],
        })
    }

    pub(super) fn apply<P: Policy>(&mut self, policy: &P) -> Result<(), ChangeError<P::Error>> {
        for role in Role::ALL {
            let index = role as usize;
            let current = policy.read(role).map_err(ChangeError::Policy)?;
            if current != self.prior[index] {
                return Err(ChangeError::PreferenceChanged(role));
            }
            if current != self.sink {
                // A failing native call can still have written the preference.
                self.pending[index] = true;
                policy
                    .write(role, &self.sink)
                    .map_err(ChangeError::Policy)?;
                if !self.matches(policy, role).map_err(ChangeError::Policy)? {
                    return Err(ChangeError::WriteNotObserved(role));
                }
            }
        }
        for role in Role::ALL {
            if !self.matches(policy, role).map_err(ChangeError::Policy)? {
                return Err(ChangeError::WriteNotObserved(role));
            }
        }
        Ok(())
    }

    pub(super) fn matches<P: Policy>(&self, policy: &P, role: Role) -> Result<bool, P::Error> {
        Ok(policy.read(role)? == self.sink)
    }

    pub(super) fn restore<P: Policy>(&mut self, policy: &P) -> Vec<ChangeError<P::Error>> {
        let mut failures = Vec::new();
        for role in Role::ALL.into_iter().rev() {
            let index = role as usize;
            if self.pending[index] {
                match self.restore_role(policy, role) {
                    Ok(()) => self.pending[index] = false,
                    Err(error) => failures.push(error),
                }
            }
        }
        failures
    }

    fn restore_role<P: Policy>(&self, policy: &P, role: Role) -> Result<(), ChangeError<P::Error>> {
        // The ABI has no compare-and-set. Leave a different value alone.
        if !self.matches(policy, role).map_err(ChangeError::Policy)? {
            return Ok(());
        }
        let prior = &self.prior[role as usize];
        policy.write(role, prior).map_err(ChangeError::Policy)?;
        if policy.read(role).map_err(ChangeError::Policy)? != *prior {
            return Err(ChangeError::WriteNotObserved(role));
        }
        Ok(())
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
        assert!(lease.restore(&fake).is_empty());
        assert_eq!(*fake.values.borrow(), original);
        assert!(lease.restore(&fake).is_empty());
        assert_eq!(fake.writes.borrow().len(), 4);
    }

    #[test]
    fn a_snapshot_read_error_leaves_all_preferences_untouched() {
        let fake = Fake::new();
        fake.failed_reads.borrow_mut().push(Role::Multimedia);
        assert!(matches!(Lease::snapshot(&fake, vec![1]), Err(Fault::Read)));
        assert!(fake.writes.borrow().is_empty());
    }

    #[test]
    fn rollback_checks_a_failing_write_that_might_already_have_taken_effect() {
        let fake = Fake::new().with_outcomes([WriteOutcome::Success, WriteOutcome::ChangeThenFail]);
        let original = fake.values.borrow().clone();
        let mut lease = snapshot(&fake);
        assert_eq!(lease.apply(&fake), Err(ChangeError::Policy(Fault::Write)));
        assert!(lease.restore(&fake).is_empty());
        assert_eq!(*fake.values.borrow(), original);
    }

    #[test]
    fn restore_skips_preferences_changed_by_others_and_ones_it_did_not_write() {
        let fake = Fake::new();
        fake.replace(Role::Console, pref("sink"));
        let mut lease = snapshot(&fake);
        lease.apply(&fake).unwrap();
        fake.replace(Role::Multimedia, pref("external"));
        assert!(lease.restore(&fake).is_empty());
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
        assert!(lease.restore(&fake).is_empty());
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
        assert!(lease.restore(&fake).is_empty());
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
        assert_eq!(lease.restore(&fake), [ChangeError::Policy(Fault::Write)]);
        assert_eq!(
            *fake.values.borrow(),
            [pref("original-console"), pref("sink")]
        );
        assert!(lease.restore(&fake).is_empty());
        assert_eq!(*fake.values.borrow(), [pref("original-console"), None]);
    }
}
