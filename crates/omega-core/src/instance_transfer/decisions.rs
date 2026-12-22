use super::*;

#[derive(Clone, Debug)]
pub struct Alternatives {
    index: usize,
    target: InstanceTemplate,
    source: Source,
    releases: Vec<Release>,
}

impl Alternatives {
    pub fn releases(&self) -> &[Release] {
        &self.releases
    }
}

impl Plan {
    pub fn original_count(&self) -> usize {
        self.snapshot.len()
    }

    pub fn project_id(&self, index: usize) -> Option<&str> {
        self.choices
            .ids
            .get(index)?
            .as_ref()
            .ok()
            .map(String::as_str)
    }

    pub fn select_group(&mut self, kind: &str, include: bool) {
        if !matches!(self.mode, Mode::New) || self.choices.ids.len() != self.snapshot.len() {
            return;
        }
        for (i, src) in self.snapshot.iter().enumerate() {
            if kind.is_empty() || kind == src.kind() {
                if include {
                    self.choices.excluded.remove(&i);
                } else {
                    self.choices.excluded.insert(i);
                }
            }
        }
        if kind.is_empty() || kind == "saves" {
            for world in &mut self.worlds {
                world.selected = include;
            }
        }
        self.rebuild();
    }

    pub async fn alternatives(
        &self,
        index: usize,
        project: &str,
        beta: bool,
        alpha: bool,
        stop: &AtomicBool,
    ) -> Result<Alternatives> {
        let src = self.snapshot.get(index).ok_or("Unknown source file")?;
        if !matches!(self.mode, Mode::New)
            || !matches!(src.kind(), "mods" | "resourcepacks" | "shaderpacks")
        {
            return Err("This file cannot be replaced".into());
        }
        let key = if project.trim().is_empty() {
            self.project_id(index)
                .ok_or("Modrinth · mr:ID / CurseForge · cf:ID")?
        } else {
            project.trim()
        };
        let c = catalog::client()?;
        let mut releases = catalog::available(
            &c,
            key,
            src.kind(),
            &self.target,
            Some(src),
            stop,
            beta || alpha,
        )
        .await
        .map_err(|e| format!("{key} · {e:?}"))?;
        releases.retain(|r| match r.channel.as_str() {
            "release" => true,
            "beta" => beta,
            "alpha" => alpha,
            _ => false,
        });
        check(stop)?;
        if releases.is_empty() {
            return Err(format!("{key} · No compatible release"));
        }
        Ok(Alternatives {
            index,
            target: self.target.clone(),
            source: src.clone(),
            releases,
        })
    }

    pub async fn choose(
        &self,
        choices: &Alternatives,
        release: usize,
        stop: &AtomicBool,
    ) -> Result<Self> {
        if !matches!(self.mode, Mode::New)
            || self.target != choices.target
            || self.snapshot.get(choices.index) != Some(&choices.source)
            || self.choices.ids.len() != self.snapshot.len()
        {
            return Err("Transfer changed. Check again.".into());
        }
        check(stop)?;
        let file = choices.releases.get(release).ok_or("Unknown release")?;
        let mut plan = self.clone();
        plan.choices.excluded.remove(&choices.index);
        plan.choices.ids[choices.index] = Ok(file.project.clone());
        plan.choices
            .projects
            .insert(file.project.clone(), Ok(file.clone()));
        plan.overrides
            .insert(choices.index, (file.project.clone(), file.id.clone()));
        plan.refresh_decisions(stop).await?;
        Ok(plan)
    }

    pub(super) async fn refresh_decisions(&mut self, stop: &AtomicBool) -> Result<()> {
        let fixed = self
            .overrides
            .values()
            .map(|(key, _)| key.clone())
            .collect::<BTreeSet<_>>();
        let mut needed = BTreeSet::new();
        let mut queue = self
            .choices
            .ids
            .iter()
            .filter_map(|id| id.as_ref().ok().cloned())
            .collect::<Vec<_>>();
        while let Some(key) = queue.pop() {
            if !needed.insert(key.clone()) {
                continue;
            }
            if let Some(Ok(file)) = self.choices.projects.get(&key) {
                queue.extend(file.required.keys().cloned());
            }
        }
        self.choices.projects.retain(|k, _| needed.contains(k));
        catalog::honor_pins(
            &catalog::client()?,
            &mut self.choices.projects,
            &self.target,
            stop,
            &fixed,
        )
        .await?;
        self.rebuild();
        Ok(())
    }

    pub fn dependency_description(&self, index: usize) -> String {
        let Some(row) = self.rows.get(index) else {
            return String::new();
        };
        let Some(file) = row.release.as_ref() else {
            return row.detail.clone();
        };
        let mut lines = vec![format!(
            "{} · {} · {} · {} · {}",
            file.project, file.id, file.version_number, file.channel, self.target.loader
        )];
        if !file.required.is_empty() {
            let deps = file
                .required
                .iter()
                .map(|(key, pin)| match pin {
                    Some(pin) => format!("{key}@{pin}"),
                    None => key.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("→ {deps}"));
        }
        let consumers: Vec<_> = self
            .rows
            .iter()
            .filter_map(|r| r.release.as_ref())
            .filter(|r| r.required.contains_key(&file.project))
            .map(|r| r.filename.as_str())
            .collect();
        if !consumers.is_empty() {
            lines.push(format!("← {}", consumers.join(", ")));
        }
        lines.join("   ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn choices_stay_with_the_reviewed_target_and_category() {
        let (_dir, mut plan) = super::super::tests::fixture();
        let mut file = plan.rows[0].release.clone().unwrap();
        plan.choices.ids = vec![Ok(file.project.clone())];
        plan.choices
            .projects
            .insert(file.project.clone(), Ok(file.clone()));
        file.id = "manual".into();
        file.channel = "beta".into();
        let choices = Alternatives {
            index: 0,
            source: plan.snapshot[0].clone(),
            target: plan.target.clone(),
            releases: vec![file],
        };
        let stop = AtomicBool::new(false);
        let mut edited = plan.choose(&choices, 0, &stop).await.unwrap();
        assert_eq!(edited.rows[0].release.as_ref().unwrap().id, "manual");
        assert_ne!(plan.rows[0].release.as_ref().unwrap().id, "manual");
        edited.select_group("mods", false);
        assert_eq!(edited.rows[0].reason, Some(Reason::Excluded));
        edited.select_group("mods", true);
        assert_eq!(edited.rows[0].release.as_ref().unwrap().channel, "beta");
        edited.target.version = "different".into();
        assert!(edited.choose(&choices, 0, &stop).await.is_err());
        assert!(plan.choose(&choices, 1, &stop).await.is_err());
    }
}
