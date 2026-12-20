-- Run in a disposable database with the auth.uid() fixture.
begin;
insert into auth.users(id) values ('11111111-1111-4111-8111-111111111111'), ('22222222-2222-4222-8222-222222222222');
set local role authenticated;
set local request.jwt.claim.sub = '11111111-1111-4111-8111-111111111111';
do $$
declare
  p jsonb := '{"schema":1,"template":{"schema":1,"icon":"tnt","loader":"Fabric","name":"One","ram_mb":3500,"version":"1.21.4"},"files":[{"kind":"mods","project":"cf:12","version":"34","hash":"0000000000000000000000000000000000000000","size":4096,"disabled":false}],"omitted":1}'::jsonb;
  link uuid;
  bad jsonb;
begin
  foreach bad in array array[p || '{"token":"x"}', p - 'files', jsonb_set(p,'{files,0,url}','"x"'),
    jsonb_set(p,'{files,0,hash}','"bad"'), jsonb_set(p,'{template,loader}','"unknown"')] loop
    begin
      perform public.omega_publish_pack(bad, 7);
      raise exception 'unexpected success';
    exception when raise_exception then
      if sqlerrm not like 'Invalid %' then raise; end if;
    end;
  end loop;
  link := public.omega_publish_pack(p, 7);
  assert public.omega_read_pack(link) = p;
  assert (select count(*) from public.omega_my_packs()) = 1;
  perform set_config('test.link',link::text,true);
  perform set_config('request.jwt.claim.sub','22222222-2222-4222-8222-222222222222',true);
  assert not public.omega_revoke_pack(link);
  assert not exists(select from public.omega_my_packs());
end;
$$;
set local role anon;
do $$
begin
  assert public.omega_read_pack(current_setting('test.link')::uuid) is not null;
  assert not has_function_privilege('anon','public.omega_my_packs()','execute');
  assert not has_function_privilege('anon','public.omega_revoke_pack(uuid)','execute');
  assert not has_function_privilege('anon','public.omega_publish_pack(jsonb,integer)','execute');
end;
$$;
reset role;
update private.omega_instance_shares set expires_at = now() - interval '1 second';
set local role authenticated;
set local request.jwt.claim.sub = '11111111-1111-4111-8111-111111111111';
do $$
begin
  assert public.omega_read_pack(current_setting('test.link')::uuid) is null;
  assert public.omega_revoke_pack(current_setting('test.link')::uuid);
  assert public.omega_read_pack(current_setting('test.link')::uuid) is null;
end;
$$;
rollback;
