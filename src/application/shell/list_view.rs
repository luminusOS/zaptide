//! Safe typed wrapper over `gtk::ListView`, `gio::ListStore`, and `gtk::SignalListItemFactory`.

use std::{
    cell::{Ref, RefCell, RefMut},
    collections::HashMap,
    marker::PhantomData,
    rc::Rc,
};

use gtk4::{
    self as gtk, gio,
    glib::{self, object::ObjectType},
    prelude::*,
};

/// Row item bound into a [`TypedListView`].
pub trait ListRowItem: 'static {
    type Root: IsA<gtk::Widget>;
    type Widgets: 'static;

    fn setup(list_item: &gtk::ListItem) -> (Self::Root, Self::Widgets);

    fn bind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root);

    fn unbind(&mut self, _widgets: &mut Self::Widgets, _root: &mut Self::Root) {}

    fn teardown(_list_item: &gtk::ListItem) {}
}

/// Selection model constructed from a `gio::ListModel`.
pub trait SelectionModelFor: IsA<gtk::SelectionModel> {
    fn from_model(model: impl IsA<gio::ListModel>) -> Self;
    #[cfg(test)]
    fn replace_model(&self, model: impl IsA<gio::ListModel>);
}

impl SelectionModelFor for gtk::SingleSelection {
    fn from_model(model: impl IsA<gio::ListModel>) -> Self {
        gtk::SingleSelection::new(Some(model))
    }

    #[cfg(test)]
    fn replace_model(&self, model: impl IsA<gio::ListModel>) {
        self.set_model(Some(&model));
    }
}

impl SelectionModelFor for gtk::NoSelection {
    fn from_model(model: impl IsA<gio::ListModel>) -> Self {
        gtk::NoSelection::new(Some(model))
    }

    #[cfg(test)]
    fn replace_model(&self, model: impl IsA<gio::ListModel>) {
        self.set_model(Some(&model));
    }
}

/// Typed handle to a row stored inside a [`TypedListView`].
#[derive(Clone, Debug)]
pub struct TypedListItem<T: 'static> {
    object: glib::BoxedAnyObject,
    _marker: PhantomData<T>,
}

impl<T: 'static> TypedListItem<T> {
    fn new(object: glib::BoxedAnyObject) -> Self {
        Self {
            object,
            _marker: PhantomData,
        }
    }

    pub fn borrow(&self) -> Ref<'_, T> {
        self.object.borrow::<T>()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, T> {
        self.object.borrow_mut::<T>()
    }
}

struct RowSlot<T: ListRowItem> {
    list_item: glib::WeakRef<gtk::ListItem>,
    widgets: T::Widgets,
}

/// Typed `gtk::ListView` backed by a `gio::ListStore` with safe in-place rebinding.
pub struct TypedListView<T: ListRowItem, S: SelectionModelFor> {
    pub view: gtk::ListView,
    pub selection_model: S,
    store: gio::ListStore,
    #[cfg(test)]
    filters: Vec<gtk::CustomFilter>,
    slots: Rc<RefCell<HashMap<usize, RowSlot<T>>>>,
    _marker: PhantomData<T>,
}

impl<T: ListRowItem, S: SelectionModelFor> Default for TypedListView<T, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: ListRowItem, S: SelectionModelFor> TypedListView<T, S> {
    pub fn new() -> Self {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection_model = S::from_model(store.clone());
        let factory = gtk::SignalListItemFactory::new();
        let slots: Rc<RefCell<HashMap<usize, RowSlot<T>>>> = Rc::default();

        factory.connect_setup({
            let slots = slots.clone();
            move |_, object| {
                let list_item = object
                    .downcast_ref::<gtk::ListItem>()
                    .expect("SignalListItemFactory setup item");
                let (root, widgets) = T::setup(list_item);
                list_item.set_child(Some(&root));
                let key = list_item.as_ptr() as usize;
                slots.borrow_mut().insert(
                    key,
                    RowSlot {
                        list_item: list_item.downgrade(),
                        widgets,
                    },
                );
            }
        });

        factory.connect_bind({
            let slots = slots.clone();
            move |_, object| {
                let list_item = object
                    .downcast_ref::<gtk::ListItem>()
                    .expect("SignalListItemFactory bind item");
                let key = list_item.as_ptr() as usize;
                let Some(item) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let Some(mut root) = list_item.child().and_downcast::<T::Root>() else {
                    return;
                };
                let mut map = slots.borrow_mut();
                if let Some(slot) = map.get_mut(&key) {
                    let mut value = item.borrow_mut::<T>();
                    value.bind(&mut slot.widgets, &mut root);
                }
            }
        });

        factory.connect_unbind({
            let slots = slots.clone();
            move |_, object| {
                let list_item = object
                    .downcast_ref::<gtk::ListItem>()
                    .expect("SignalListItemFactory unbind item");
                let key = list_item.as_ptr() as usize;
                let Some(item) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let Some(mut root) = list_item.child().and_downcast::<T::Root>() else {
                    return;
                };
                let mut map = slots.borrow_mut();
                if let Some(slot) = map.get_mut(&key) {
                    let mut value = item.borrow_mut::<T>();
                    value.unbind(&mut slot.widgets, &mut root);
                }
            }
        });

        factory.connect_teardown({
            let slots = slots.clone();
            move |_, object| {
                let list_item = object
                    .downcast_ref::<gtk::ListItem>()
                    .expect("SignalListItemFactory teardown item");
                T::teardown(list_item);
                let key = list_item.as_ptr() as usize;
                slots.borrow_mut().remove(&key);
                list_item.set_child(None::<&gtk::Widget>);
            }
        });

        let view = gtk::ListView::new(Some(selection_model.clone()), Some(factory));
        Self {
            view,
            selection_model,
            store,
            #[cfg(test)]
            filters: Vec::new(),
            slots,
            _marker: PhantomData,
        }
    }

    pub fn len(&self) -> u32 {
        self.store.n_items()
    }

    pub fn is_empty(&self) -> bool {
        self.store.n_items() == 0
    }

    pub fn get(&self, position: u32) -> Option<TypedListItem<T>> {
        self.store
            .item(position)
            .and_downcast::<glib::BoxedAnyObject>()
            .map(TypedListItem::new)
    }

    pub fn get_visible(&self, position: u32) -> Option<TypedListItem<T>> {
        self.get(position)
    }

    #[cfg(test)]
    pub fn append(&mut self, value: T) {
        self.store.append(&glib::BoxedAnyObject::new(value));
    }

    pub fn insert(&mut self, position: u32, value: T) {
        self.store
            .insert(position, &glib::BoxedAnyObject::new(value));
    }

    pub fn remove(&mut self, position: u32) {
        self.store.remove(position);
    }

    pub fn clear(&mut self) {
        self.store.remove_all();
    }

    pub fn extend_from_iter<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        let items: Vec<glib::BoxedAnyObject> =
            iter.into_iter().map(glib::BoxedAnyObject::new).collect();
        if !items.is_empty() {
            self.store.splice(self.store.n_items(), 0, &items);
        }
    }

    /// Replaces the item at `position` and rebinds its realized widget in place
    /// without emitting `items-changed`, preserving selection and scroll anchor.
    pub fn rebind(&self, position: u32, value: T) {
        let Some(object) = self
            .store
            .item(position)
            .and_downcast::<glib::BoxedAnyObject>()
        else {
            return;
        };
        *object.borrow_mut::<T>() = value;
        let mut slots = self.slots.borrow_mut();
        for slot in slots.values_mut() {
            let Some(list_item) = slot.list_item.upgrade() else {
                continue;
            };
            let matches = list_item
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .is_some_and(|current| current == object);
            if matches && let Some(mut root) = list_item.child().and_downcast::<T::Root>() {
                let mut item = object.borrow_mut::<T>();
                item.bind(&mut slot.widgets, &mut root);
                return;
            }
        }
    }

    #[cfg(test)]
    pub fn add_filter<F: Fn(&T) -> bool + 'static>(&mut self, f: F) {
        let filter = gtk::CustomFilter::new(move |obj| {
            obj.downcast_ref::<glib::BoxedAnyObject>()
                .is_some_and(|item| f(&item.borrow::<T>()))
        });
        let current_model: gio::ListModel = self
            .selection_model
            .upcast_ref::<gtk::SelectionModel>()
            .property("model");
        let filtered = gtk::FilterListModel::new(Some(current_model), Some(filter.clone()));
        self.selection_model.replace_model(filtered);
        self.filters.push(filter);
    }

    #[cfg(test)]
    pub fn notify_filter_changed(&self, index: usize) -> bool {
        let Some(filter) = self.filters.get(index) else {
            return false;
        };
        filter.changed(gtk::FilterChange::Different);
        true
    }
}
