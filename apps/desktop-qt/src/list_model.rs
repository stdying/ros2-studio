//! `QtOps`: the primitives of the list protocol (`application::list::ListOps`) on a Qt list
//! model (template `item_model.rs`).
//!
//! Each list model is a `QAbstractListModel` QObject whose Rust struct holds its list
//! service in an `Option` (created once the studio is there). The begin / modify / end
//! order is driven by the service (`list::run`, `list::sorted::apply`); the primitives here
//! only translate to `beginInsertRows` / `endRemoveRows` / `dataChanged`. Qt may call back
//! `rowCount()` / `data()` during `begin*`; the services hold no borrow of themselves while
//! a primitive runs.

/// Qt's rows are `int`.
pub(crate) fn clamp(n: u64) -> i32 {
    n.min(i32::MAX as u64) as i32
}

/// Defines `$ops`, the `ListOps<$list>` of QObject `$model` whose Rust struct keeps the list
/// in `$field: Option<$list>`. The model declares the inherited `begin*` / `end*` methods
/// (`unsafe fn`), `index` and the `dataChanged` signal.
macro_rules! qt_list_ops {
    ($ops:ident, $model:ty, $list:ty, $field:ident) => {
        pub(crate) struct $ops<'a>(::core::pin::Pin<&'a mut $model>);

        impl ros2studio_application::list::ListOps<$list> for $ops<'_> {
            fn service(&self) -> &$list {
                use cxx_qt::CxxQtType;
                // `$ops` is only made while the list exists (see `ops()` of the model).
                self.0.rust().$field.as_ref().expect("the list exists while its ops do")
            }

            fn mutate(&mut self, f: &mut dyn FnMut(&mut $list)) {
                use cxx_qt::CxxQtType;
                if let Some(list) = self.0.as_mut().rust_mut().get_mut().$field.as_mut() {
                    f(list);
                }
            }

            // SAFETY (the `unsafe` blocks below): the list protocol always ends what it
            // begins, with the rows counted as Qt expects.
            fn begin_insert(&mut self, first: u64, last: u64) {
                use $crate::list_model::clamp;
                unsafe { self.0.as_mut().begin_insert_rows(&cxx_qt_lib::QModelIndex::default(), clamp(first), clamp(last)) }
            }

            fn end_insert(&mut self) {
                unsafe { self.0.as_mut().end_insert_rows() }
            }

            fn begin_remove(&mut self, first: u64, last: u64) {
                use $crate::list_model::clamp;
                unsafe { self.0.as_mut().begin_remove_rows(&cxx_qt_lib::QModelIndex::default(), clamp(first), clamp(last)) }
            }

            fn end_remove(&mut self) {
                unsafe { self.0.as_mut().end_remove_rows() }
            }

            fn begin_reset(&mut self) {
                unsafe { self.0.as_mut().begin_reset_model() }
            }

            fn end_reset(&mut self) {
                unsafe { self.0.as_mut().end_reset_model() }
            }

            fn changed(&mut self, first: u64, last: u64) {
                use $crate::list_model::clamp;
                let root = cxx_qt_lib::QModelIndex::default();
                let a = self.0.index(clamp(first), 0, &root);
                let b = self.0.index(clamp(last), 0, &root);
                self.0.as_mut().data_changed(&a, &b, &cxx_qt_lib::QVector::<i32>::default());
            }
        }
    };
}

pub(crate) use qt_list_ops;

/// The role table of a model (`roleNames()`); roles start at `Qt::UserRole + 1`.
pub(crate) fn role_names(names: &[&str]) -> cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray> {
    let mut roles = cxx_qt_lib::QHash::<cxx_qt_lib::QHashPair_i32_QByteArray>::default();
    for (i, name) in names.iter().enumerate() {
        roles.insert(USER_ROLE + 1 + i as i32, cxx_qt_lib::QByteArray::from(*name));
    }
    roles
}

/// `Qt::UserRole`.
pub(crate) const USER_ROLE: i32 = 0x0100;

/// The index into a role table of `role`, if it is one of the model's.
pub(crate) fn role_index(role: i32, count: usize) -> Option<usize> {
    let i = usize::try_from(role - USER_ROLE - 1).ok()?;
    (i < count).then_some(i)
}
