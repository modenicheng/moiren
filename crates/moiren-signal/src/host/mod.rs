//! One movable RT owner; preparation and final reclamation are non-RT.
mod binding;
mod scope;
pub(crate) mod slot;

use crate::{
    ActivateError, HostError, Shape, Topic,
    budget::{self, Budget, Charge},
    lifecycle::{DirectoryId, TopicLease},
};
pub use binding::{
    BindingKey, ErasedBinding, HostId, OpSignalBindings, PreparedPublisher, PublisherHandle,
};
use binding::{BindingOwner, SlotRoot};
pub use scope::{SignalBlockWriteGuard, SignalScope};
use slot::Owner;
use std::{
    alloc::Layout,
    marker::PhantomData,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

static NEXT_HOST: AtomicU64 = AtomicU64::new(1);
type HostSlot = Option<(crate::TopicId, Owner<SlotRoot>)>;

fn identity(counter: &AtomicU64) -> Result<u64, HostError> {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |value| {
            value.checked_add(1)
        })
        .map_err(|_| HostError::BindingExhausted)
}

pub(crate) struct HostRoot {
    pub(crate) id: HostId,
    directory: DirectoryId,
    capacity: usize,
    stopped: AtomicBool,
    basis: AtomicU64,
    identities: AtomicU64,
    slots: Mutex<Box<[HostSlot]>>,
    budget: Budget,
}

/// Cloneable cleanup/preparation root. Keep one on non-RT until the host and
/// all returned updates have been transferred back for destruction.
#[derive(Clone)]
pub struct HostControl {
    root: Owner<HostRoot>,
}

pub(crate) struct Table {
    identity: u64,
    basis: u64,
    pub(crate) bindings: Box<[ErasedBinding]>,
    root: Owner<HostRoot>,
    _charge: Charge,
    #[cfg(test)]
    _drop_probe: Option<DropProbe>,
}

#[cfg(test)]
pub(crate) struct DropProbe {
    owner: std::thread::ThreadId,
    drops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    wrong_thread: std::sync::Arc<AtomicBool>,
}

#[cfg(test)]
impl Drop for DropProbe {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
        if std::thread::current().id() != self.owner {
            self.wrong_thread.store(true, Ordering::Relaxed);
        }
    }
}

/// Owning candidate. Prepare/drop on non-RT; activation may move it on RT.
pub struct PreparedHostUpdate {
    table: Option<Table>,
}
impl std::fmt::Debug for PreparedHostUpdate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedHostUpdate")
            .field("prepared", &self.table.is_some())
            .finish()
    }
}

/// Replaced owners must be returned to non-RT reclamation without dropping on RT.
#[must_use = "return retired owners to non-RT cleanup"]
pub struct RetiredHostUpdate {
    _table: Option<Table>,
}
impl std::fmt::Debug for RetiredHostUpdate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RetiredHostUpdate")
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct ActivateFailure {
    pub error: ActivateError,
    pub update: PreparedHostUpdate,
}

/// Unique Send, non-Clone, non-Sync publisher authority. Drop only after the
/// audio owner stops and transfers this object back to non-RT cleanup.
///
/// ```compile_fail
/// fn duplicate(host: moiren_signal::RtHost) { let _ = host.clone(); }
/// ```
/// ```compile_fail
/// fn require_sync<Value: Sync>() {}
/// require_sync::<moiren_signal::RtHost>();
/// ```
pub struct RtHost {
    pub(crate) active: Option<Table>,
    pub(crate) root: Owner<HostRoot>,
    marker: PhantomData<std::cell::Cell<()>>,
}

impl HostControl {
    /// Stable preparation identity, independent of the currently active table.
    pub fn id(&self) -> HostId {
        self.root.id
    }
    pub(crate) fn create(
        directory: DirectoryId,
        budget: &Budget,
        capacity: usize,
    ) -> Result<(Self, RtHost), HostError> {
        if capacity == 0 {
            return Err(HostError::InvalidCapacity);
        }
        let bytes = budget::array::<HostSlot>(capacity)
            .and_then(|slots| budget::add(slots.size(), budget::arc_layout::<HostRoot>()?.size()))
            .and_then(|bytes| budget::add(bytes, budget::reservation_bytes()?))
            .map_err(|_| HostError::BudgetExceeded)?;
        let charge = budget
            .try_reserve(bytes)
            .map_err(|_| HostError::BudgetExceeded)?;
        let id = HostId(identity(&NEXT_HOST)?);
        let root = Owner::new(
            HostRoot {
                id,
                directory,
                capacity,
                stopped: AtomicBool::new(false),
                basis: AtomicU64::new(0),
                identities: AtomicU64::new(1),
                slots: Mutex::new((0..capacity).map(|_| None).collect()),
                budget: budget.clone(),
            },
            charge,
        );
        Ok((
            Self { root: root.clone() },
            RtHost {
                root,
                active: None,
                marker: PhantomData,
            },
        ))
    }
    pub fn new_binding(&self) -> Result<BindingKey, HostError> {
        if self.root.stopped.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }
        Ok(BindingKey {
            host: self.root.id,
            value: identity(&self.root.identities)?,
        })
    }
    pub fn prepare<P: Shape>(
        &self,
        topic: &Topic<P>,
        key: BindingKey,
    ) -> Result<PreparedPublisher<P>, HostError> {
        if topic.id.directory != self.root.directory {
            return Err(HostError::ForeignTopic);
        }
        if key.host != self.root.id {
            return Err(HostError::UnknownBinding);
        }
        let mut slots = self
            .root
            .slots
            .lock()
            .expect("host preparation gate poisoned");
        if self.root.stopped.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }
        let mut leases = topic.state.gate.lock().expect("lifecycle gate poisoned");
        if topic.state.demand.is_closed() {
            return Err(HostError::Closed);
        }
        let owner = topic.state.host_owner.load(Ordering::Acquire);
        if owner != 0 && owner != self.root.id.0 {
            return Err(HostError::PublisherConflict);
        }
        let index = slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|(id, _)| *id == topic.id))
            .or_else(|| slots.iter().position(Option::is_none))
            .or_else(|| {
                slots.iter().position(|slot| {
                    slot.as_ref()
                        .is_some_and(|(_, slot)| slot.state.demand.is_closed())
                })
            })
            .ok_or(HostError::HostCapacity)?;
        let same_topic = slots[index].as_ref().is_some_and(|(id, _)| *id == topic.id);
        let bytes = budget::arc_layout::<BindingOwner>()
            .and_then(|layout| budget::add(layout.size(), budget::reservation_bytes()?))
            .map_err(|_| HostError::BudgetExceeded)?;
        let (charge, slot_charge) = if !same_topic {
            let slot_bytes = budget::arc_layout::<SlotRoot>()
                .and_then(|layout| budget::add(layout.size(), budget::reservation_bytes()?))
                .map_err(|_| HostError::BudgetExceeded)?;
            let (charge, slot_charge) = self
                .root
                .budget
                .try_reserve_pair(bytes, slot_bytes)
                .map_err(|_| HostError::BudgetExceeded)?;
            (charge, Some(slot_charge))
        } else {
            (
                self.root
                    .budget
                    .try_reserve(bytes)
                    .map_err(|_| HostError::BudgetExceeded)?,
                None,
            )
        };
        let identity = identity(&self.root.identities)?;
        leases.checked_add(1).ok_or(HostError::HostCapacity)?;
        let slot = match &slots[index] {
            Some((id, slot)) if *id == topic.id => slot.clone(),
            _ => {
                let cell = topic
                    .state
                    .cell
                    .lock()
                    .expect("publisher root poisoned")
                    .as_ref()
                    .expect("registered producer root")
                    .clone();
                let slot = Owner::new(
                    SlotRoot {
                        state: topic.state.clone(),
                        cell,
                    },
                    slot_charge.expect("reserved new slot"),
                );
                if let Some((_, old)) = &slots[index] {
                    // Closed is permanent and required every plan lease to
                    // finish. No active/retired RT table can refer to this slot;
                    // reclaim its claim under its gate, then free only off RT.
                    let old_leases = old.state.gate.lock().expect("lifecycle gate poisoned");
                    debug_assert_eq!(*old_leases, 0);
                    old.state.host_owner.store(0, Ordering::Release);
                }
                slots[index] = Some((topic.id, slot.clone()));
                topic
                    .state
                    .host_owner
                    .store(self.root.id.0, Ordering::Release);
                slot
            }
        };
        let (pointer, refresh) = P::bind_cell(&slot.cell);
        let lease = TopicLease::acquire_locked(&topic.state, &mut leases)
            .expect("validated lifecycle lease");
        Ok(PreparedPublisher {
            binding: ErasedBinding {
                owner: Owner::new(
                    BindingOwner {
                        host: self.root.id,
                        key,
                        identity,
                        topic: topic.id,
                        capacity: slot.cell.capacity(),
                        shape: std::any::TypeId::of::<P>(),
                        pointer,
                        refresh,
                        slot,
                        _lease: lease,
                    },
                    charge,
                ),
            },
            marker: PhantomData,
        })
    }
    pub fn prepare_update(
        &self,
        bindings: &[ErasedBinding],
    ) -> Result<PreparedHostUpdate, HostError> {
        let _gate = self
            .root
            .slots
            .lock()
            .expect("host preparation gate poisoned");
        if self.root.stopped.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }
        if bindings.len() > self.root.capacity {
            return Err(HostError::HostCapacity);
        }
        for (index, binding) in bindings.iter().enumerate() {
            if binding.owner.host != self.root.id {
                return Err(HostError::PublisherConflict);
            }
            if binding.owner.slot.state.demand.is_closed() {
                return Err(HostError::Closed);
            }
            if bindings[..index]
                .iter()
                .any(|other| other.owner.topic == binding.owner.topic)
            {
                return Err(HostError::PublisherConflict);
            }
        }
        let charge = table_charge(
            &self.root.budget,
            bindings.len(),
            Layout::new::<Table>().size(),
        )?;
        let table = Table {
            identity: identity(&self.root.identities)?,
            basis: self.root.basis.load(Ordering::Acquire),
            bindings: bindings.to_vec().into_boxed_slice(),
            root: self.root.clone(),
            _charge: charge,
            #[cfg(test)]
            _drop_probe: None,
        };
        Ok(PreparedHostUpdate { table: Some(table) })
    }
}

pub(crate) fn table_charge(
    budget: &Budget,
    count: usize,
    metadata: usize,
) -> Result<Charge, HostError> {
    let bytes = budget::array::<ErasedBinding>(count)
        .and_then(|layout| budget::add(layout.size(), metadata))
        .and_then(|bytes| budget::add(bytes, budget::reservation_bytes()?))
        .map_err(|_| HostError::BudgetExceeded)?;
    budget
        .try_reserve(bytes)
        .map_err(|_| HostError::BudgetExceeded)
}

impl PreparedHostUpdate {
    pub fn op_bindings(&self, key: BindingKey) -> Result<OpSignalBindings, HostError> {
        let table = self.table.as_ref().ok_or(HostError::Closed)?;
        let count = table
            .bindings
            .iter()
            .filter(|binding| binding.owner.key == key)
            .count();
        if key.host != table.root.id || count == 0 {
            return Err(HostError::UnknownBinding);
        }
        let charge = table_charge(
            &table.root.budget,
            count,
            Layout::new::<OpSignalBindings>().size(),
        )?;
        let mut bindings = Vec::with_capacity(count);
        bindings.extend(
            table
                .bindings
                .iter()
                .filter(|binding| binding.owner.key == key)
                .cloned(),
        );
        Ok(OpSignalBindings {
            table: table.identity,
            host: table.root.id,
            key,
            bindings: bindings.into_boxed_slice(),
            _root: table.root.clone(),
            _charge: charge,
        })
    }
}

/// Validation holds both exclusive borrows. Dropping it leaves every owner in
/// place; committing only moves preallocated tables and returns replaced owners.
///
/// ```compile_fail
/// fn send(transaction: moiren_signal::ActivationTransaction<'_>) {
///     std::thread::scope(|threads| { threads.spawn(move || drop(transaction)); });
/// }
/// ```
/// ```compile_fail
/// fn duplicate(transaction: moiren_signal::ActivationTransaction<'_>) { let _ = transaction.clone(); }
/// ```
pub struct ActivationTransaction<'a> {
    host: &'a mut RtHost,
    update: &'a mut PreparedHostUpdate,
    marker: PhantomData<std::rc::Rc<()>>,
}
impl Drop for ActivationTransaction<'_> {
    fn drop(&mut self) {}
}
impl ActivationTransaction<'_> {
    pub fn commit(self) -> RetiredHostUpdate {
        let table = self.update.table.take().expect("validated prepared table");
        if let Some(active) = &self.host.active {
            for binding in &active.bindings {
                binding.owner.slot.state.set_bound_leased(false);
            }
        }
        for binding in &table.bindings {
            binding.owner.slot.state.set_bound_leased(true);
        }
        self.host
            .root
            .basis
            .store(table.identity, Ordering::Release);
        RetiredHostUpdate {
            _table: self.host.active.replace(table),
        }
    }
}
impl RtHost {
    pub fn activation<'a>(
        &'a mut self,
        update: &'a mut PreparedHostUpdate,
    ) -> Result<ActivationTransaction<'a>, ActivateError> {
        let table = update.table.as_ref().ok_or(ActivateError::StaleBasis)?;
        if table.root.id != self.root.id {
            return Err(ActivateError::ForeignHost);
        }
        if self.root.stopped.load(Ordering::Acquire) {
            return Err(ActivateError::Closed);
        }
        if table.basis != self.root.basis.load(Ordering::Acquire) {
            return Err(ActivateError::StaleBasis);
        }
        if table.bindings.len() > self.root.capacity {
            return Err(ActivateError::HostCapacity);
        }
        for binding in &table.bindings {
            if binding.owner.slot.state.demand.is_closed() {
                return Err(ActivateError::Closed);
            }
            if binding.owner.slot.state.host_owner.load(Ordering::Acquire) != self.root.id.0 {
                return Err(ActivateError::PublisherConflict);
            }
        }
        Ok(ActivationTransaction {
            host: self,
            update,
            marker: PhantomData,
        })
    }
    pub fn activate(
        &mut self,
        mut update: PreparedHostUpdate,
    ) -> Result<RetiredHostUpdate, ActivateFailure> {
        let result = match self.activation(&mut update) {
            Ok(transaction) => Ok(transaction.commit()),
            Err(error) => Err(error),
        };
        result.map_err(|error| ActivateFailure { error, update })
    }
    pub fn begin_block(&mut self) {
        slot::refresh(self);
    }
    pub fn scope<'a>(&'a mut self, bindings: &'a OpSignalBindings) -> SignalScope<'a> {
        SignalScope {
            host: self,
            bindings,
            marker: PhantomData,
        }
    }
}
impl Drop for RtHost {
    fn drop(&mut self) {
        let slots = self
            .root
            .slots
            .lock()
            .expect("host preparation gate poisoned");
        self.root.stopped.store(true, Ordering::Release);
        for (_, slot) in slots.iter().flatten() {
            let _gate = slot.state.gate.lock().expect("lifecycle gate poisoned");
            slot.state.publisher_bound.store(false, Ordering::Release);
            slot.state.host_owner.store(0, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests;
