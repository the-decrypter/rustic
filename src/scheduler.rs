use crate::machine::log;
use crate::memory::PAGE_BYTES;
use crate::paging;
use crate::storage::Storage;
use crate::user::{self, Context};

const QUANTUM_TICKS: u64 = 2;
const MAX_SLICES: usize = 128;

struct Job {
    context: Context,
    data: [u8; PAGE_BYTES],
    stack: [u8; PAGE_BYTES],
    exit: Option<usize>,
    preempted: bool,
}

impl Job {
    fn new(argument: u64) -> Self {
        Self {
            context: Context::new(argument),
            data: [0; PAGE_BYTES],
            stack: [0; PAGE_BYTES],
            exit: None,
            preempted: false,
        }
    }
}

pub struct Queue {
    jobs: [Job; 2],
    next: usize,
    remaining: usize,
}

impl Queue {
    pub fn new() -> Self {
        Self {
            jobs: [Job::new(1), Job::new(2)],
            next: 0,
            remaining: MAX_SLICES,
        }
    }

    pub fn step(&mut self, volume: &Storage) -> Option<[Option<usize>; 2]> {
        let index = if self.jobs[self.next].exit.is_none() {
            self.next
        } else {
            1 - self.next
        };
        self.next = 1 - index;
        self.remaining -= 1;
        let job = &mut self.jobs[index];
        let id = index + 1;
        paging::install_user_image(user::job_image(), &job.data);
        paging::restore_user_stack(&job.stack);
        let status = user::run_slice(&mut job.context, volume, QUANTUM_TICKS);
        if status == user::PREEMPTED {
            paging::save_user_memory(&mut job.data, &mut job.stack);
            if !job.preempted {
                job.preempted = true;
                log(format_args!("jobs: task {id} preempted\n"));
            }
        } else {
            job.exit = Some(status);
            log(format_args!("jobs: task {id} exited {status}\n"));
        }
        if self.remaining != 0 && self.jobs.iter().any(|job| job.exit.is_none()) {
            return None;
        }
        log(format_args!("jobs: complete\n"));
        Some(core::array::from_fn(|index| self.jobs[index].exit))
    }
}
