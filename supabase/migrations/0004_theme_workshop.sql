-- Store declarative colors only. No archive extraction, scripts or remote assets.
create table private.workshop_themes (
  id text primary key check (id ~ '^[a-z0-9][a-z0-9.-]{2,63}$'),
  owner_id uuid not null references public.profiles on delete cascade,
  package jsonb not null check (octet_length(package::text) <= 24576),
  tags text[] not null default '{}',
  published boolean not null default true,
  blocked boolean not null default false,
  updated_at timestamptz not null default now()
);
create index workshop_owner on private.workshop_themes(owner_id);
create index workshop_recent on private.workshop_themes(updated_at desc);
create table private.workshop_feedback (
  theme text references private.workshop_themes on delete cascade,
  member uuid references public.profiles on delete cascade,
  rating smallint check (rating between 1 and 5),
  installed boolean not null default false,
  comment text check (length(comment) <= 500),
  posted_at timestamptz,
  primary key(theme,member)
);
create table private.workshop_reports (
  theme text references private.workshop_themes on delete cascade,
  member uuid references public.profiles on delete cascade,
  version bigint not null,
  reason text not null check (length(trim(reason)) between 3 and 500),
  created_at timestamptz not null default now(),
  primary key(theme,member,version)
);
create table private.workshop_moderators (
  member uuid primary key references public.profiles on delete cascade
);
create table private.workshop_sync (
  member uuid primary key references public.profiles on delete cascade,
  zones jsonb not null,
  revision bigint not null default 1
);
alter table private.workshop_themes enable row level security;
alter table private.workshop_feedback enable row level security;
alter table private.workshop_reports enable row level security;
alter table private.workshop_moderators enable row level security;
alter table private.workshop_sync enable row level security;
revoke all on private.workshop_themes, private.workshop_feedback, private.workshop_reports,
  private.workshop_moderators, private.workshop_sync from public, anon, authenticated;

create function private.validate_colors(zones jsonb)
returns void language plpgsql immutable set search_path = '' as $$
declare z jsonb;
begin
  if (jsonb_typeof(zones) = 'object' and octet_length(zones::text) <= 16384
      and zones ?& array['topbar','catalog','background']
      and zones - array['topbar','catalog','background'] = '{}') is not true then
    raise exception 'Invalid zones';
  end if;
  for z in select value from jsonb_each(zones) loop
    if (jsonb_typeof(z) = 'object'
        and z - array['enabled','color','intensity','patternIntensity','mode','numDots',
          'baseAngle','distance','activeSwatchIndex','harmonyType'] = '{}'
        and jsonb_typeof(z->'enabled') = 'boolean' and z->>'color' ~ '^#[0-9a-fA-F]{6}$'
        and z->'intensity' between '0'::jsonb and '100'::jsonb
        and z->'patternIntensity' between '0'::jsonb and '100'::jsonb
        and z->>'mode' in ('dark','light','dynamic')
        and (not z ? 'numDots' or z->'numDots' in ('1'::jsonb,'2'::jsonb,'3'::jsonb))
        and (not z ? 'baseAngle' or z->'baseAngle' between '-360'::jsonb and '360'::jsonb)
        and (not z ? 'distance' or z->'distance' between '0'::jsonb and '38'::jsonb)
        and (not z ? 'activeSwatchIndex' or (z->'activeSwatchIndex' between '-1'::jsonb and '23'::jsonb
          and z->>'activeSwatchIndex' ~ '^-?[0-9]+$'))
        and (not z ? 'harmonyType' or z->>'harmonyType' in
          ('analogous','triadic','complementary','splitComplementary','singleAnalogous'))) is not true then
      raise exception 'Invalid color settings';
    end if;
  end loop;
end;
$$;

create function public.omega_publish_theme(item jsonb, labels text[])
returns void language plpgsql security definer set search_path = '' as $$
declare
  me uuid := auth.uid();
  username text;
begin
  select p.username into strict username from public.profiles p where p.id = me for update;
  if (jsonb_typeof(item) = 'object' and item->'schema' = '1'::jsonb
      and jsonb_typeof(item->'id') = 'string'
      and jsonb_typeof(item->'name') = 'string'
      and jsonb_typeof(item->'description') = 'string'
      and length(trim(item->>'name')) > 0 and length(item->>'name') <= 60
      and length(item->>'description') <= 240
      and length(trim(username)) between 1 and 60
      and (username || (item->>'description') || (item->>'name')) !~ '[[:cntrl:]]'
      and item->'version' between '1'::jsonb and '9007199254740991'::jsonb
      and item->>'version' ~ '^[0-9]+$'
      and item->>'launcher' ~ '^[0-9]+[.][0-9]+[.][0-9]+$'
      and item->'dependencies' = '[]' and item->'permissions' = '["theme"]'
      and item - array['schema','id','name','description','author','version','launcher',
         'dependencies','permissions','zones'] = '{}'
      and cardinality(labels) <= 5
      and not exists(select from unnest(labels) tag where tag is null or tag !~ '^[[:alnum:]А-Яа-яЁёІіЄєЇїҐґ_-]{1,24}$')
     ) is not true then raise exception 'Invalid package'; end if;
  perform private.validate_colors(item->'zones');
  if (select count(*) from private.workshop_themes where owner_id = me) >= 50
     and not exists(select from private.workshop_themes where id = item->>'id' and owner_id = me)
     then raise exception 'Theme limit'; end if;
  insert into private.workshop_themes as t(id,owner_id,package,tags)
    values(item->>'id',me,item || jsonb_build_object('author',username),labels)
    on conflict(id) do update set package=excluded.package, tags=excluded.tags, published=true, updated_at=now()
    where t.owner_id = me and not t.blocked and t.package->'version' < excluded.package->'version';
  if not found then raise exception 'Theme conflict'; end if;
end;
$$;

create function public.omega_browse_themes(launcher text, query text, ordering text, page integer)
returns table(package jsonb, tags text[], installs bigint, rating numeric, updated_at timestamptz, mine boolean)
language sql stable security definer set search_path = '' as $$
  select t.package, t.tags, count(*) filter(where f.installed), round(avg(f.rating),1),
    t.updated_at, coalesce(t.owner_id = auth.uid(),false)
  from private.workshop_themes t left join private.workshop_feedback f on f.theme = t.id
  where t.published and not t.blocked and t.package->>'launcher' = launcher
    and strpos(lower(concat_ws(' ',t.package->>'name',t.package->>'description',t.package->>'author',
              array_to_string(t.tags,' '))),lower(trim(query))) > 0
  group by t.id
  order by case when ordering = 'popular' then count(*) filter(where f.installed) end desc,
    t.updated_at desc, t.id
  limit 12 offset (12 * least(10000,greatest(0,page)));
$$;

create function public.omega_theme_comments(target text)
returns table(author text, comment text, posted_at timestamptz)
language sql stable security definer set search_path = '' as $$
  select p.username, f.comment, f.posted_at from private.workshop_feedback f
  join private.workshop_themes t on f.theme=t.id join public.profiles p on p.id=f.member
  where t.id=target and t.published and not t.blocked and f.comment is not null
  order by f.posted_at desc limit 50;
$$;

create function public.omega_theme_action(target text, release bigint, action text, body text default '')
returns void language plpgsql security definer set search_path = '' as $$
declare me uuid := auth.uid(); owner uuid;
begin
  if me is null then raise exception 'Sign in required'; end if;
  select owner_id into strict owner from private.workshop_themes
    where id=target and published and not blocked and (package->>'version')::bigint=release for update;
  if action='withdraw' and me=owner then
    update private.workshop_themes set published=false where id=target;
  elsif action='report' then
    insert into private.workshop_reports(theme,member,version,reason) values(target,me,release,trim(body))
      on conflict(theme,member,version) do update set reason=excluded.reason,created_at=now();
  elsif action='rate' and me<>owner and body ~ '^[1-5]$' then
    insert into private.workshop_feedback(theme,member,rating) values(target,me,body::smallint)
      on conflict(theme,member) do update set rating=excluded.rating;
  elsif action='install' then
    insert into private.workshop_feedback(theme,member,installed) values(target,me,true)
      on conflict(theme,member) do update set installed=true;
  elsif action='comment' and body is not null then
    insert into private.workshop_feedback(theme,member,comment,posted_at)
      values(target,me,nullif(trim(body),''),now())
      on conflict(theme,member) do update set comment=excluded.comment,posted_at=now();
  else raise exception 'Action denied'; end if;
end;
$$;

create function public.omega_theme_moderate(target text default null, release bigint default null, decision text default null)
returns table(theme_id text, version_number bigint, reason text, blocked boolean)
language plpgsql security definer set search_path = '' as $$
begin
  if not exists(select from private.workshop_moderators where member=auth.uid()) then
    raise exception 'Moderator required';
  end if;
  if target is not null then
    if decision in ('block','restore') then
      update private.workshop_themes set blocked=(decision='block')
        where id=target and (package->>'version')::bigint=release;
      if not found then raise exception 'Stale version'; end if;
    elsif decision='dismiss' then
      if exists(select from private.workshop_themes t where t.id=target and t.blocked) then
        raise exception 'Restore theme before dismissing reports';
      end if;
      delete from private.workshop_reports where theme=target and version=release;
    else raise exception 'Invalid decision'; end if;
  end if;
  return query select r.theme,r.version,r.reason,t.blocked from private.workshop_reports r
    join private.workshop_themes t on r.theme=t.id order by r.created_at limit 100;
end;
$$;

create function public.omega_theme_sync(colors jsonb default null, expected bigint default null)
returns table(zones jsonb, revision bigint)
language plpgsql security definer set search_path = '' as $$
declare me uuid := auth.uid();
begin
  if me is null then raise exception 'Sign in required'; end if;
  if colors is not null then
    perform private.validate_colors(colors);
    if expected=0 then
      insert into private.workshop_sync(member,zones) values(me,colors) on conflict do nothing;
    else
      update private.workshop_sync s set zones=colors, revision=s.revision+1
        where s.member=me and s.revision=expected;
    end if;
    if not found then raise exception 'Stale revision'; end if;
  end if;
  return query select s.zones,s.revision from private.workshop_sync s where s.member=me;
end;
$$;

revoke execute on function public.omega_publish_theme, public.omega_browse_themes,
 public.omega_theme_comments, public.omega_theme_action, public.omega_theme_moderate,
 public.omega_theme_sync from public, anon, authenticated;
grant execute on function public.omega_browse_themes, public.omega_theme_comments to anon, authenticated;
grant execute on function public.omega_publish_theme, public.omega_theme_action,
 public.omega_theme_moderate, public.omega_theme_sync to authenticated;
