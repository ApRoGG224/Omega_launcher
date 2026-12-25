begin;
insert into auth.users values ('11111111-1111-4111-8111-111111111111'),('22222222-2222-4222-8222-222222222222'),
  ('33333333-3333-4333-8333-333333333333');
insert into public.profiles(id,username,friend_code) select id, left(id::text,5), id::text from auth.users;
insert into private.workshop_moderators values ('33333333-3333-4333-8333-333333333333');
set local role authenticated;
set local request.jwt.claim.sub='11111111-1111-4111-8111-111111111111';
do $$
declare
  z jsonb := '{"enabled":true,"color":"#125abc","intensity":50,"patternIntensity":50,"mode":"dark"}';
  colors jsonb := jsonb_build_object('topbar',z,'catalog',z,'background',z);
  p jsonb := '{"id":"test.city","name":"City","description":"Lights","author":"wrong","launcher":"0.1.1",
    "version":1,"schema":1,"permissions":["theme"],"dependencies":[]}'::jsonb || jsonb_build_object('zones',colors);
  bad jsonb;
begin
  foreach bad in array array[p || '{"script":"x"}',p-'zones',p || '{"permissions":["files"]}',
      jsonb_set(p,'{zones,catalog,intensity}','101'),jsonb_set(p,'{zones,background,color}','"red"'),
      jsonb_set(p,'{zones,topbar,script}','"script"')] loop
    begin
      perform public.omega_publish_theme(bad,'{}');
      assert false;
    exception when raise_exception then
      if sqlerrm not like 'Invalid %' then raise; end if;
    end;
  end loop;
  perform public.omega_publish_theme(p,'{blue}');
  assert (select package->>'author'='11111' and mine from public.omega_browse_themes('0.1.1','blue','popular',0));
  perform public.omega_publish_theme(p || '{"version":2}','{blue}');
  assert (select revision=1 from public.omega_theme_sync(colors,0));
  begin
    perform public.omega_theme_sync(colors,0);
    assert false;
  exception when raise_exception then assert sqlerrm='Stale revision'; end;
  assert (select revision=2 from public.omega_theme_sync(colors,1));
  perform set_config('request.jwt.claim.sub','22222222-2222-4222-8222-222222222222',true);
  assert not exists(select from public.omega_theme_sync());
  begin
    perform public.omega_publish_theme(p || '{"version":3}','{}');
    assert false;
  exception when raise_exception then assert sqlerrm='Theme conflict'; end;
  begin
    perform public.omega_theme_action('test.city',2,'withdraw');
    assert false;
  exception when raise_exception then assert sqlerrm='Action denied'; end;
  perform public.omega_theme_action('test.city',2,'install');
  perform public.omega_theme_action('test.city',2,'install');
  perform public.omega_theme_action('test.city',2,'rate','4');
  perform public.omega_theme_action('test.city',2,'comment','Very nice');
  perform public.omega_theme_action('test.city',2,'report','Misleading description');
  begin
    perform public.omega_theme_moderate('test.city',2,'block');
    assert false;
  exception when raise_exception then assert sqlerrm='Moderator required'; end;
end;
$$;
set local role anon;
set local request.jwt.claim.sub='';
do $$
begin
  assert not has_function_privilege('anon','public.omega_theme_action(text,bigint,text,text)','execute');
  assert not has_function_privilege('anon','public.omega_theme_sync(jsonb,bigint)','execute');
  assert (select installs=1 and rating=4 and not mine from public.omega_browse_themes('0.1.1','city','popular',0));
  assert (select comment='Very nice' from public.omega_theme_comments('test.city'));
end;
$$;
set local role authenticated;
set local request.jwt.claim.sub='33333333-3333-4333-8333-333333333333';
do $$
begin
  assert (select reason='Misleading description' from public.omega_theme_moderate());
  perform public.omega_theme_moderate('test.city',2,'block');
  assert not exists(select from public.omega_browse_themes('0.1.1','','recent',0));
  assert not exists(select from public.omega_theme_comments('test.city'));
  perform public.omega_theme_moderate('test.city',2,'restore');
  perform public.omega_theme_moderate('test.city',2,'dismiss');
  assert not exists(select from public.omega_theme_moderate());
  perform set_config('request.jwt.claim.sub','11111111-1111-4111-8111-111111111111',true);
  perform public.omega_theme_action('test.city',2,'withdraw');
  assert not exists(select from public.omega_browse_themes('0.1.1','','recent',0));
end;
$$;
rollback;
