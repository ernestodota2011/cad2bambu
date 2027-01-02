//! En qué va un trabajo, para contárselo a quien lo espera.

use crate::tr;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Starting,
    Building,
    Checking,
    Placing,
    Slicing,
}

impl Step {
    pub fn text(self) -> String {
        match self {
            Self::Starting => tr!(es: "Preparando el trabajo", en: "Getting the job ready"),
            Self::Building => tr!(es: "Construyendo la pieza", en: "Building the part"),
            Self::Checking => tr!(
                es: "Comprobando medidas y si se puede imprimir",
                en: "Checking the measurements and whether it can be printed",
            ),
            Self::Placing => tr!(
                es: "Colocando la pieza en la placa",
                en: "Placing the part on the plate",
            ),
            Self::Slicing => tr!(
                es: "Laminando con Bambu Studio",
                en: "Slicing with Bambu Studio",
            ),
        }
    }
}

tokio::task_local! {
    static WATCHED: watch::Sender<Step>;
}

/// Ejecuta `work` y anota en `steps` cada paso al que llega.
pub async fn watched<T>(steps: watch::Sender<Step>, work: impl Future<Output = T>) -> T {
    WATCHED.scope(steps, work).await
}

/// Si nadie mira el trabajo, no hace nada.
pub fn enter(step: Step) {
    let _ = WATCHED.try_with(|steps| steps.send_replace(step));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_job_tells_its_own_steps() {
        enter(Step::Slicing);
        let (ours, our_steps) = watch::channel(Step::Starting);
        let (theirs, their_steps) = watch::channel(Step::Starting);
        let job = async |step| {
            tokio::task::yield_now().await;
            enter(step);
        };
        tokio::join!(
            watched(ours, job(Step::Building)),
            watched(theirs, job(Step::Slicing)),
        );
        assert_eq!(*our_steps.borrow(), Step::Building);
        assert_eq!(*their_steps.borrow(), Step::Slicing);
    }
}
