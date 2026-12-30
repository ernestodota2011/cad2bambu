use std::future::pending;

/// Termina cuando la persona pulsa Ctrl+C o Ctrl+Inter, o cierra la ventana. En ese último caso
/// Windows deja unos 5 segundos para limpiar.
#[cfg(windows)]
pub async fn interrupted() {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};

    let (Ok(mut c), Ok(mut inter), Ok(mut close)) = (ctrl_c(), ctrl_break(), ctrl_close()) else {
        return pending().await;
    };
    tokio::select! {
        _ = c.recv() => {}
        _ = inter.recv() => {}
        _ = close.recv() => {}
    }
}

#[cfg(not(windows))]
pub async fn interrupted() {
    if tokio::signal::ctrl_c().await.is_err() {
        pending().await
    }
}
