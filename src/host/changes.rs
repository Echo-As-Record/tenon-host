//! 在线变更只替换目标槽位。暂停是临时调度约束，不改变部署中的启用意图。
use super::*;

impl Host {
    pub(crate) fn deployment_root(&self) -> &Root {
        &self.root
    }

    /// 预演整批摘除后的依赖传播。Starting 也会失去必要依赖，但不贡献就绪服务。
    pub(crate) fn impact(&self, ids: &BTreeSet<ModuleId>) -> BTreeSet<ModuleId> {
        let mut ready = self.ready.clone();
        ready.retain(|id, _| !ids.contains(id));
        let mut lost = BTreeSet::new();
        loop {
            let before = ready.len();
            for (id, slot) in &self.slots {
                if !ids.contains(id)
                    && !lost.contains(id)
                    && slot.live.as_ref().is_some_and(|l| l.drain.is_none())
                    && !self.catalog[id].satisfied(&self.catalog, &ready)
                {
                    lost.insert(id.clone());
                    ready.remove(id);
                }
            }
            if ready.len() == before {
                return lost;
            }
        }
    }

    pub(crate) fn pause(&mut self, ids: &BTreeSet<ModuleId>) {
        for id in ids {
            // 被隔离的包只有安装记录，没有运行槽位。
            if let Some(slot) = self.slots.get_mut(id) {
                slot.paused = true;
                slot.checking = None;
                self.drain(id, "deployment_change");
            }
        }
        self.order_drains();
        self.reconcile();
    }

    pub(crate) fn drained(&self, ids: &BTreeSet<ModuleId>) -> io::Result<bool> {
        let mut done = true;
        for id in ids {
            let Some(slot) = self.slots.get(id) else {
                continue;
            };
            if let Some(error) = &slot.reap_error {
                return Err(io::Error::other(format!("{id}: {error}")));
            }
            // 即使已有一个任务尚未结束，也要检查其余槽位的回收错误。
            done &= slot.live.is_none() && slot.retiring.is_none();
        }
        Ok(done)
    }

    pub(crate) fn resume(&mut self, ids: &BTreeSet<ModuleId>) {
        for id in ids {
            if let Some(slot) = self.slots.get_mut(id) {
                slot.paused = false;
                slot.reset_retry();
            }
        }
    }

    pub(crate) fn publish(
        &mut self,
        ids: &BTreeSet<ModuleId>,
        catalog: Catalog,
        paths: BTreeMap<ModuleId, PathBuf>,
        approvals: BTreeMap<ModuleId, Approval>,
    ) -> io::Result<()> {
        Self::check_deployment(&catalog, &paths)?;
        if !self.drained(ids)? {
            return Err(io::Error::other("previous deployment still running"));
        }
        // 在修改任何槽位前核对边界，不能覆盖其他实例或让新模块漏过启动核验。
        let retained = self.slots.keys().filter(|id| !ids.contains(*id));
        if approvals.keys().any(|id| !catalog.contains_key(id))
            || !retained.eq(catalog.keys().filter(|id| !approvals.contains_key(*id)))
        {
            return Err(invalid("invalid deployment replacement"));
        }
        for id in ids {
            self.ready.remove(id);
            self.slots.remove(id);
        }
        // 排空中的其他提供者可能还记着已回收的消费者，不能等待同名的新实例。
        for live in self.slots.values_mut().filter_map(|s| s.live.as_mut()) {
            live.wait_for.retain(|id| !ids.contains(id));
        }
        for (id, approval) in approvals {
            self.slots.insert(
                id,
                Slot {
                    approval: Some(approval),
                    ..Slot::default()
                },
            );
        }
        self.catalog = catalog;
        self.paths = paths;
        self.expire();
        self.reconcile();
        Ok(())
    }
}
