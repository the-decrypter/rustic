use crate::elf::Executable;
use crate::machine::log;
use crate::paging;
use crate::storage::{NAME, Storage};
use crate::user::{self, Context, Outcome};
use crate::user_files::FileTable;

const QUANTUM_TICKS: u64 = 2;
const MAX_SLICES: usize = 128;
pub(crate) const CAPACITY: usize = paging::BACKGROUND.len();

struct Job {
    context: Context,
    name: [u8; NAME],
    files: FileTable,
    outcome: Outcome,
    preempted: bool,
    remaining: usize,
}

impl Job {
    fn new(
        space: paging::UserSpace,
        executable: Executable<'_>,
        argument: u64,
        name: &[u8],
        launch: &[u8],
    ) -> Self {
        paging::prepare(space, executable.code, executable.data);
        let mut label = [0; NAME];
        label[..name.len()].copy_from_slice(name);
        Self {
            context: Context::new(argument, executable.entry_offset),
            name: label,
            files: FileTable::new(launch),
            outcome: Outcome::new(),
            preempted: false,
            remaining: MAX_SLICES,
        }
    }

    fn builtin(space: paging::UserSpace, argument: u64) -> Self {
        Self::new(
            space,
            Executable {
                code: user::job_image(),
                data: &[],
                entry_offset: 0,
            },
            argument,
            b"built-in demo",
            b"",
        )
    }
}

pub struct Queue {
    jobs: [Option<Job>; CAPACITY],
    next: usize,
}

impl Queue {
    pub const fn new() -> Self {
        Self {
            jobs: [const { None }; CAPACITY],
            next: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.iter().all(Option::is_none)
    }

    pub fn enqueue_builtins(&mut self) {
        assert!(self.is_empty());
        self.jobs = [
            Some(Job::builtin(paging::BACKGROUND[0], 1)),
            Some(Job::builtin(paging::BACKGROUND[1], 2)),
        ];
    }

    pub fn enqueue(
        &mut self,
        executable: Executable<'_>,
        name: &[u8],
        argument: &[u8],
    ) -> Option<usize> {
        let index = self.jobs.iter().position(Option::is_none)?;
        self.jobs[index] = Some(Job::new(
            paging::BACKGROUND[index],
            executable,
            0,
            name,
            argument,
        ));
        Some(index + 1)
    }

    pub fn name(&self, slot: usize) -> Option<[u8; NAME]> {
        Some(self.jobs.get(slot.checked_sub(1)?)?.as_ref()?.name)
    }

    pub fn stop(&mut self, slot: usize) -> bool {
        slot.checked_sub(1)
            .and_then(|index| self.jobs.get_mut(index))
            .and_then(Option::take)
            .is_some()
    }

    pub fn step(&mut self, volume: &Storage) -> Option<(usize, Outcome)> {
        let index = if self.jobs[self.next].is_some() {
            self.next
        } else {
            1 - self.next
        };
        let job = self.jobs[index].as_mut()?;
        self.next = 1 - index;
        job.remaining -= 1;
        let id = index + 1;
        let status = paging::in_background_space(paging::BACKGROUND[index], || {
            if !job.preempted {
                log(format_args!(
                    "jobs: task {id} root {:#x}\n",
                    paging::active_root()
                ));
            }
            user::run_slice(
                &mut job.context,
                volume,
                &mut job.files,
                &mut job.outcome,
                QUANTUM_TICKS,
            )
        });
        if status == user::PREEMPTED {
            if !job.preempted {
                job.preempted = true;
                log(format_args!("jobs: task {id} preempted\n"));
            }
            if job.remaining > 0 {
                return None;
            }
            log(format_args!("jobs: task {id} reached the slice limit\n"));
        } else {
            log(format_args!("jobs: task {id} exited {status}\n"));
        }
        self.jobs[index].take().map(|mut finished| {
            finished.outcome.write = finished.files.take_write();
            (id, finished.outcome)
        })
    }
}
