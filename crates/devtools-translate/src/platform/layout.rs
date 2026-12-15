//! 原生尺寸回调直接布局，不借用 Window 或等待宿主事件循环。
use anyhow::Result;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bounds {
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub(super) trait Surface {
    fn set_bounds(&self, bounds: Bounds) -> Result<()>;
}

struct Target {
    surface: Weak<dyn Surface>,
    toolbar: bool,
}

pub(super) struct Layout {
    toolbar_height: Cell<f64>,
    targets: RefCell<Vec<Target>>,
}
impl Default for Layout {
    fn default() -> Self {
        Self {
            toolbar_height: Cell::new(f64::from(crate::ipc::TITLEBAR_HEIGHT)),
            targets: RefCell::new(Vec::new()),
        }
    }
}
impl Layout {
    pub fn attach<T: Surface + 'static>(&self, surface: &Rc<T>, toolbar: bool) {
        let surface: Rc<dyn Surface> = surface.clone();
        let mut targets = self.targets.borrow_mut();
        targets.retain(|target| target.surface.strong_count() > 0);
        targets.push(Target {
            surface: Rc::downgrade(&surface),
            toolbar,
        });
    }
    pub fn set_toolbar_height(&self, height: f64) {
        self.toolbar_height.set(height);
    }
    pub fn content_bounds(&self, [width, height]: [f64; 2]) -> Bounds {
        Bounds {
            y: self.toolbar_height.get(),
            width: width.max(1.0),
            height: (height - self.toolbar_height.get()).max(1.0),
        }
    }
    pub fn apply(&self, size: [f64; 2]) -> Result<()> {
        // 系统调用可能重入窗口过程；调用前结束所有 RefCell 借用。
        let targets: Vec<_> = self
            .targets
            .borrow()
            .iter()
            .filter_map(|target| {
                target
                    .surface
                    .upgrade()
                    .map(|surface| (surface, target.toolbar))
            })
            .collect();
        for (surface, toolbar) in targets {
            let bounds = if toolbar {
                Bounds {
                    y: 0.0,
                    width: size[0].max(1.0),
                    height: self.toolbar_height.get(),
                }
            } else {
                self.content_bounds(size)
            };
            surface.set_bounds(bounds)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct View(RefCell<Vec<Bounds>>);
    impl Surface for View {
        fn set_bounds(&self, bounds: Bounds) -> Result<()> {
            self.0.borrow_mut().push(bounds);
            Ok(())
        }
    }
    #[test]
    fn native_callback_updates_all_surfaces_without_host_polling() {
        let layout = Rc::new(Layout::default());
        let toolbar = Rc::new(View::default());
        let content = Rc::new(View::default());
        let hidden_tab = Rc::new(View::default());
        layout.attach(&toolbar, true);
        layout.attach(&content, false);
        layout.attach(&hidden_tab, false);
        let resize = {
            let layout = layout.clone();
            move |size| layout.apply(size).unwrap()
        };
        resize([800.0, 600.0]);
        assert_eq!(
            toolbar.0.borrow()[0],
            Bounds {
                y: 0.0,
                width: 800.0,
                height: 40.0
            }
        );
        assert_eq!(
            content.0.borrow()[0],
            Bounds {
                y: 40.0,
                width: 800.0,
                height: 560.0
            }
        );
        layout.set_toolbar_height(78.0);
        resize([1000.0, 700.0]);
        assert_eq!(
            hidden_tab.0.borrow()[1],
            Bounds {
                y: 78.0,
                width: 1000.0,
                height: 622.0
            }
        );
        drop(content);
        resize([640.0, 460.0]);
        assert_eq!(toolbar.0.borrow().len(), 3);
    }
}
