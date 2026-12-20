-- Only a holder of the random link can read one manifest. No listing is public.
create schema if not exists private;
create table private.omega_instance_shares (
  id uuid primary key default gen_random_uuid(),
  owner_id uuid not null references auth.users(id) on delete cascade,
  manifest jsonb not null check (octet_length(manifest::text) <= 524288),
  expires_at timestamptz not null
);
create index omega_shares_owner on private.omega_instance_shares(owner_id, expires_at);
alter table private.omega_instance_shares enable row level security;
revoke all on private.omega_instance_shares from public, anon, authenticated;

create function public.omega_publish_pack(payload jsonb, days integer)
returns uuid language plpgsql security definer set search_path = '' as $$
declare
  owner uuid := auth.uid();
  t jsonb := payload->'template';
  item jsonb;
  result uuid;
begin
  if owner is null then raise exception 'Sign in required'; end if;
  if (days in (1, 7, 30) and jsonb_typeof(payload) = 'object'
    and octet_length(payload::text) <= 524288
    and payload - array['schema','template','files','omitted'] = '{}'::jsonb
    and payload->'schema' = '1'::jsonb
    and jsonb_typeof(payload->'omitted') = 'number'
    and (payload->>'omitted')::int between 0 and 100000
    and jsonb_typeof(payload->'files') = 'array'
    and jsonb_array_length(payload->'files') <= 1500
    and jsonb_typeof(t) = 'object'
    and t - array['schema','name','icon','version','loader','ram_mb'] = '{}'::jsonb
    and t->'schema' = '1'::jsonb
    and jsonb_typeof(t->'name') = 'string'
    and octet_length(trim(t->>'name')) between 1 and 240
    and t->>'name' !~ '[[:cntrl:]]'
    and t->>'icon' in ('diamond_sword','diamond_pickaxe','obsidian','end_crystal','totem_of_undying','golden_apple','ender_pearl','tnt','netherite_sword')
    and t->>'version' ~ '^[a-zA-Z0-9_ .+-]{1,96}$'
    and t->>'loader' in ('Vanilla','Fabric','Forge','NeoForge','Quilt')
    and jsonb_typeof(t->'ram_mb') = 'number'
    and (t->>'ram_mb')::int between 512 and 32768) is not true
    then raise exception 'Invalid template'; end if;
  for item in select value from jsonb_array_elements(payload->'files') loop
    if (jsonb_typeof(item) = 'object'
      and item - array['kind','project','version','hash','size','disabled'] = '{}'::jsonb
      and item->>'kind' in ('mods','resourcepacks','shaderpacks')
      and ((item->>'project' ~ '^mr:[a-zA-Z0-9_-]{1,64}$' and item->>'hash' ~ '^[0-9a-f]{128}$')
        or (item->>'project' ~ '^cf:[0-9]{1,20}$' and item->>'hash' ~ '^[0-9a-f]{40}$'))
      and jsonb_typeof(item->'version') = 'string'
      and item->>'version' ~ '^[a-zA-Z0-9_-]{1,64}$'
      and jsonb_typeof(item->'size') = 'number'
      and (item->>'size')::bigint between 1 and 2147483648
      and jsonb_typeof(item->'disabled') = 'boolean') is not true
      then raise exception 'Invalid catalog file'; end if;
  end loop;
  perform pg_advisory_xact_lock(hashtext(owner::text));
  delete from private.omega_instance_shares where owner_id = owner and expires_at <= now();
  if (select count(*) from private.omega_instance_shares where owner_id = owner) >= 30
    then raise exception 'Revoke an active link before publishing another'; end if;
  insert into private.omega_instance_shares(owner_id, manifest, expires_at)
    values (owner, payload, now() + make_interval(days => days)) returning id into result;
  return result;
end;
$$;

create function public.omega_read_pack(link_id uuid)
returns jsonb language sql stable security definer set search_path = '' as $$
  select manifest from private.omega_instance_shares
    where id = link_id and expires_at > now()
$$;

create function public.omega_my_packs()
returns table(id uuid, name text, expires_at timestamptz)
language sql stable security definer set search_path = '' as $$
  select s.id, s.manifest#>>'{template,name}', s.expires_at from private.omega_instance_shares s
    where s.owner_id = auth.uid() and s.expires_at > now() order by s.expires_at
$$;

create function public.omega_revoke_pack(link_id uuid)
returns boolean language sql security definer set search_path = '' as $$
  with revoked as (delete from private.omega_instance_shares
    where id = link_id and owner_id = auth.uid() returning id)
  select exists(select 1 from revoked)
$$;

revoke all on function public.omega_publish_pack(jsonb,integer), public.omega_read_pack(uuid),
  public.omega_my_packs(), public.omega_revoke_pack(uuid) from public, anon, authenticated;
grant execute on function public.omega_read_pack(uuid) to anon, authenticated;
grant execute on function public.omega_publish_pack(jsonb,integer), public.omega_my_packs(),
  public.omega_revoke_pack(uuid) to authenticated;
