use crate::machine::log;
use crate::memory::PAGE_BYTES;
use crate::paging;
use crate::storage::Storage;
use crate::user::{self, Context};

const QUANTUM_TICKS: u64 = 2;
const MAX_ROUNDS: usize = 8;

struct Job {
    context: Context,
    data: [u8; PAGE_BYTES],
    stack: [u8; PAGE_BYTES],
    exit: Option<usize>,
}

impl Job {
    fn new(argument: u64) -> Self {
        Self {
            context: Context::new(argument),
            data: [0; PAGE_BYTES],
            stack: [0; PAGE_BYTES],
            exit: None,
        }
    }
}

pub fn run(volume: &Storage) -> [Option<usize>; 2] {
    let mut jobs = [Job::new(1), Job::new(2)];
    for _ in 0..MAX_ROUNDS {
        for (index, job) in jobs.iter_mut().enumerate() {
            if job.exit.is_some() {
                continue;
            }
            let id = index + 1;
            paging::install_user_image(user::job_image(), &job.data);
            paging::restore_user_stack(&job.stack);
            let status = user::run_slice(&mut job.context, volume, QUANTUM_TICKS);
            if status == user::PREEMPTED {
                paging::save_user_memory(&mut job.data, &mut job.stack);
                log(format_args!("jobs: task {id} preempted\n"));
            } else {
                job.exit = Some(status);
                log(format_args!("jobs: task {id} exited {status}\n"));
            }
        }
        if jobs.iter().all(|job| job.exit.is_some()) {
            break;
        }
    }
    log(format_args!("jobs: complete\n"));
    jobs.map(|job| job.exit)
}
