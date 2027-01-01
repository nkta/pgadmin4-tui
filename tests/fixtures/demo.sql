-- Jeu de données minimal des tests d'intégration (base demo).
-- Chargé par scripts/pg-matrix.sh ; compatible PostgreSQL 12 et plus.
CREATE ROLE pw_test LOGIN PASSWORD 'secret';
CREATE ROLE grant_role_a;
CREATE ROLE grant_role_b;
CREATE DATABASE ddl_replay2;
\connect demo
CREATE EXTENSION IF NOT EXISTS postgres_fdw;
CREATE EXTENSION IF NOT EXISTS file_fdw;
CREATE EXTENSION IF NOT EXISTS pldbgapi;
GRANT CONNECT ON DATABASE demo TO pw_test;

CREATE SCHEMA ventes;
CREATE FUNCTION ventes.add(a integer, b integer) RETURNS integer LANGUAGE sql AS $$SELECT a + b$$;
CREATE FUNCTION ventes.add(a text, b text) RETURNS text LANGUAGE sql AS $$SELECT a || b$$;
CREATE FUNCTION ventes.trg() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$;
CREATE TABLE ventes.clients (
    id serial PRIMARY KEY,
    nom text NOT NULL,
    "Ville" text,
    cree_le timestamptz DEFAULT now()
);
CREATE TABLE ventes."user" (id integer);
CREATE VIEW ventes.v_clients AS SELECT id, nom, "Ville", cree_le FROM ventes.clients;
CREATE MATERIALIZED VIEW ventes.mv_nb AS SELECT count(*) AS nb FROM ventes.clients;
CREATE INDEX clients_nom_idx ON ventes.clients ((1));
CREATE TRIGGER t_clients BEFORE INSERT ON ventes.clients FOR EACH ROW EXECUTE PROCEDURE ventes.trg();
INSERT INTO ventes.clients (nom, "Ville") VALUES ('Dupont', 'Lyon'), ('Martin', NULL), ('L Été', 'Nantes');
REFRESH MATERIALIZED VIEW ventes.mv_nb;

-- Schémas utilisés par les tests d'intégration (structure seule).

CREATE SCHEMA ddl_test2;

CREATE SCHEMA edit_test;

CREATE SCHEMA erd_test;

CREATE SCHEMA grant_test;

CREATE SCHEMA insert_test;

CREATE SCHEMA tree_test;

CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA tree_test;

CREATE SERVER srv_tree_test FOREIGN DATA WRAPPER file_fdw;

CREATE SERVER srv_tree_test2 FOREIGN DATA WRAPPER postgres_fdw OPTIONS (dbname 'demo', host '127.0.0.1', port '5432');

CREATE USER MAPPING FOR postgres SERVER srv_tree_test2 OPTIONS (password 'secret_tree_test2', "user" 'postgres');

CREATE TYPE tree_test.adresse AS (
	rue text,
	ville text,
	code_postal character varying(10)
);

COMMENT ON TYPE tree_test.adresse IS 'Adresse postale composite';

DO $$BEGIN
  IF current_setting('server_version_num')::int >= 140000 THEN
    EXECUTE 'CREATE TYPE tree_test.float8_range AS RANGE (subtype = double precision, multirange_type_name = tree_test.float8_multirange, subtype_diff = float8mi)';
  ELSE
    EXECUTE 'CREATE TYPE tree_test.float8_range AS RANGE (subtype = double precision, subtype_diff = float8mi)';
  END IF;
END$$;

COMMENT ON TYPE tree_test.float8_range IS 'Intervalle de flottants';

CREATE DOMAIN tree_test.montant_positif AS numeric(12,2) NOT NULL DEFAULT 0
	CONSTRAINT montant_positif_check CHECK ((VALUE >= (0)::numeric));

COMMENT ON DOMAIN tree_test.montant_positif IS 'Montant positif ou nul';

CREATE TYPE tree_test.statut_commande AS ENUM (
    'brouillon',
    'validee',
    'expediee',
    'annulee'
);

COMMENT ON TYPE tree_test.statut_commande IS 'Statut d''une commande';

CREATE FUNCTION grant_test.add_nums(a integer, b integer) RETURNS integer
    LANGUAGE sql
    AS $$SELECT a + b$$;

CREATE PROCEDURE grant_test.noop(IN msg text)
    LANGUAGE plpgsql
    AS $$BEGIN PERFORM msg; END;$$;

CREATE FUNCTION tree_test.fn_audit_ddl() RETURNS event_trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    -- Trigger d'événement de test (aucune action).
END;
$$;

CREATE TABLE ddl_test2.dossiers (
    id bigint NOT NULL,
    proprietaire text NOT NULL,
    categorie text NOT NULL,
    montant numeric(12,2) DEFAULT 0 NOT NULL,
    CONSTRAINT dossiers_montant_check CHECK ((montant >= (0)::numeric))
);

ALTER TABLE ONLY ddl_test2.dossiers FORCE ROW LEVEL SECURITY;

COMMENT ON TABLE ddl_test2.dossiers IS 'Table de test RLS, règles et statistiques étendues';

COMMENT ON COLUMN ddl_test2.dossiers.proprietaire IS 'Rôle propriétaire de la ligne';

ALTER TABLE ddl_test2.dossiers ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME ddl_test2.dossiers_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE edit_test."Table Spéciale" (
    "Order""Id" integer NOT NULL,
    "select" text,
    "actif?" boolean
);

CREATE TABLE edit_test.articles (
    id integer NOT NULL,
    nom text NOT NULL,
    quantite integer,
    prix numeric(10,2),
    date_ajout date,
    actif boolean,
    note text
);

CREATE TABLE edit_test.lignes_commande (
    commande_id integer NOT NULL,
    code_ligne text NOT NULL,
    libelle text,
    montant numeric(8,2),
    valide boolean,
    livraison date
);

CREATE TABLE edit_test.sans_pk (
    nom text,
    valeur integer
);

CREATE TABLE erd_test.departements (
    id integer NOT NULL,
    code character varying(16) NOT NULL,
    nom text NOT NULL
);

CREATE SEQUENCE erd_test.departements_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE erd_test.departements_id_seq OWNED BY erd_test.departements.id;

CREATE TABLE erd_test.employes (
    id integer NOT NULL,
    departement_id integer NOT NULL,
    manager_id integer,
    nom character varying(100) NOT NULL,
    email text NOT NULL,
    date_embauche date NOT NULL
);

CREATE SEQUENCE erd_test.employes_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE erd_test.employes_id_seq OWNED BY erd_test.employes.id;

CREATE TABLE erd_test.etiquettes (
    id integer NOT NULL,
    libelle character varying(50) NOT NULL
);

CREATE SEQUENCE erd_test.etiquettes_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE erd_test.etiquettes_id_seq OWNED BY erd_test.etiquettes.id;

CREATE TABLE erd_test.profils_employes (
    employe_id integer NOT NULL,
    bio text,
    telephone character varying(30)
);

CREATE TABLE erd_test.projets (
    tenant_id integer NOT NULL,
    code character varying(20) NOT NULL,
    titre text NOT NULL,
    responsable_id integer,
    cree_le timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE erd_test.taches (
    id integer NOT NULL,
    projet_tenant_id integer NOT NULL,
    projet_code character varying(20) NOT NULL,
    assignee_id integer,
    titre text NOT NULL,
    statut character varying(20) NOT NULL
);

CREATE SEQUENCE erd_test.taches_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE erd_test.taches_id_seq OWNED BY erd_test.taches.id;

CREATE TABLE grant_test.items (
    id integer NOT NULL,
    label text NOT NULL
);

CREATE SEQUENCE grant_test.items_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE grant_test.items_id_seq OWNED BY grant_test.items.id;

CREATE MATERIALIZED VIEW grant_test.mv_items AS
 SELECT id,
    label
   FROM grant_test.items
  WITH NO DATA;

CREATE SEQUENCE grant_test.seq_items
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE VIEW grant_test.v_items AS
 SELECT id,
    label
   FROM grant_test.items;

CREATE TABLE insert_test."Table Spéciale" (
    "Order""Id" integer NOT NULL,
    "select" text NOT NULL,
    "note spéciale" text DEFAULT 'par défaut'::text
);

CREATE SEQUENCE insert_test."Table Spéciale_Order""Id_seq"
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE insert_test."Table Spéciale_Order""Id_seq" OWNED BY insert_test."Table Spéciale"."Order""Id";

CREATE TABLE insert_test.articles (
    id integer NOT NULL,
    nom text NOT NULL,
    quantite integer DEFAULT 1 NOT NULL,
    prix numeric(10,2) DEFAULT 0.00,
    actif boolean DEFAULT true NOT NULL,
    date_ajout date DEFAULT CURRENT_DATE,
    note text DEFAULT 'RAS'::text,
    tags text[] DEFAULT '{}'::text[],
    meta jsonb DEFAULT '{}'::jsonb
);

CREATE SEQUENCE insert_test.articles_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE insert_test.articles_id_seq OWNED BY insert_test.articles.id;

CREATE TABLE insert_test.lignes_commande (
    commande_id integer NOT NULL,
    code_ligne character varying(16) NOT NULL,
    libelle text NOT NULL,
    montant numeric(10,2) DEFAULT 0.00 NOT NULL,
    livree boolean DEFAULT false
);

CREATE TABLE insert_test.produits_auto (
    id integer NOT NULL,
    ref_num integer NOT NULL,
    nom text NOT NULL,
    prix_ht numeric(10,2) DEFAULT 10.00 NOT NULL,
    tva numeric(4,2) DEFAULT 0.20 NOT NULL,
    prix_ttc numeric(10,2) GENERATED ALWAYS AS (round((prix_ht * ((1)::numeric + tva)), 2)) STORED,
    remarque text DEFAULT 'standard'::text
);

ALTER TABLE insert_test.produits_auto ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME insert_test.produits_auto_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

ALTER TABLE insert_test.produits_auto ALTER COLUMN ref_num ADD GENERATED BY DEFAULT AS IDENTITY (
    SEQUENCE NAME insert_test.produits_auto_ref_num_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE insert_test.sans_pk (
    cle text,
    valeur integer
);

CREATE TABLE insert_test.table_vide (
    id integer NOT NULL,
    libelle text NOT NULL
);

CREATE SEQUENCE insert_test.table_vide_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE insert_test.table_vide_id_seq OWNED BY insert_test.table_vide.id;

CREATE TABLE insert_test.tout_auto (
    id integer NOT NULL,
    code text GENERATED ALWAYS AS (('AUTO-'::text || (id)::text)) STORED
);

ALTER TABLE insert_test.tout_auto ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME insert_test.tout_auto_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE FOREIGN TABLE tree_test.ft_hosts (
    ligne text
)
SERVER srv_tree_test
OPTIONS (
    delimiter '',
    filename '/etc/hosts',
    format 'text'
);

COMMENT ON FOREIGN TABLE tree_test.ft_hosts IS 'Table étrangère de test via file_fdw';

CREATE TABLE tree_test.mesures (
    id integer NOT NULL,
    date_mesure date NOT NULL,
    montant tree_test.montant_positif,
    statut tree_test.statut_commande DEFAULT 'brouillon'::tree_test.statut_commande,
    lieu tree_test.adresse
)
PARTITION BY RANGE (date_mesure);

CREATE TABLE tree_test.mesures_2024 (
    id integer NOT NULL,
    date_mesure date NOT NULL,
    montant tree_test.montant_positif,
    statut tree_test.statut_commande DEFAULT 'brouillon'::tree_test.statut_commande,
    lieu tree_test.adresse
);

CREATE TABLE tree_test.mesures_2025 (
    id integer NOT NULL,
    date_mesure date NOT NULL,
    montant tree_test.montant_positif,
    statut tree_test.statut_commande DEFAULT 'brouillon'::tree_test.statut_commande,
    lieu tree_test.adresse
);

ALTER TABLE ONLY tree_test.mesures ATTACH PARTITION tree_test.mesures_2024 FOR VALUES FROM ('2024-01-01') TO ('2025-01-01');

ALTER TABLE ONLY tree_test.mesures ATTACH PARTITION tree_test.mesures_2025 FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');

ALTER TABLE ONLY erd_test.departements ALTER COLUMN id SET DEFAULT nextval('erd_test.departements_id_seq'::regclass);

ALTER TABLE ONLY erd_test.employes ALTER COLUMN id SET DEFAULT nextval('erd_test.employes_id_seq'::regclass);

ALTER TABLE ONLY erd_test.etiquettes ALTER COLUMN id SET DEFAULT nextval('erd_test.etiquettes_id_seq'::regclass);

ALTER TABLE ONLY erd_test.taches ALTER COLUMN id SET DEFAULT nextval('erd_test.taches_id_seq'::regclass);

ALTER TABLE ONLY grant_test.items ALTER COLUMN id SET DEFAULT nextval('grant_test.items_id_seq'::regclass);

ALTER TABLE ONLY insert_test."Table Spéciale" ALTER COLUMN "Order""Id" SET DEFAULT nextval('insert_test."Table Spéciale_Order""Id_seq"'::regclass);

ALTER TABLE ONLY insert_test.articles ALTER COLUMN id SET DEFAULT nextval('insert_test.articles_id_seq'::regclass);

ALTER TABLE ONLY insert_test.table_vide ALTER COLUMN id SET DEFAULT nextval('insert_test.table_vide_id_seq'::regclass);

ALTER TABLE ONLY ddl_test2.dossiers
    ADD CONSTRAINT dossiers_pkey PRIMARY KEY (id);

ALTER TABLE ONLY edit_test."Table Spéciale"
    ADD CONSTRAINT "Table Spéciale_pkey" PRIMARY KEY ("Order""Id");

ALTER TABLE ONLY edit_test.articles
    ADD CONSTRAINT articles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY edit_test.lignes_commande
    ADD CONSTRAINT lignes_commande_pkey PRIMARY KEY (commande_id, code_ligne);

ALTER TABLE ONLY erd_test.departements
    ADD CONSTRAINT departements_code_key UNIQUE (code);

ALTER TABLE ONLY erd_test.departements
    ADD CONSTRAINT departements_pkey PRIMARY KEY (id);

ALTER TABLE ONLY erd_test.employes
    ADD CONSTRAINT employes_email_key UNIQUE (email);

ALTER TABLE ONLY erd_test.employes
    ADD CONSTRAINT employes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY erd_test.etiquettes
    ADD CONSTRAINT etiquettes_libelle_key UNIQUE (libelle);

ALTER TABLE ONLY erd_test.etiquettes
    ADD CONSTRAINT etiquettes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY erd_test.profils_employes
    ADD CONSTRAINT profils_employes_pkey PRIMARY KEY (employe_id);

ALTER TABLE ONLY erd_test.projets
    ADD CONSTRAINT projets_pkey PRIMARY KEY (tenant_id, code);

ALTER TABLE ONLY erd_test.taches
    ADD CONSTRAINT taches_pkey PRIMARY KEY (id);

ALTER TABLE ONLY grant_test.items
    ADD CONSTRAINT items_pkey PRIMARY KEY (id);

ALTER TABLE ONLY insert_test."Table Spéciale"
    ADD CONSTRAINT "Table Spéciale_pkey" PRIMARY KEY ("Order""Id");

ALTER TABLE ONLY insert_test.articles
    ADD CONSTRAINT articles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY insert_test.lignes_commande
    ADD CONSTRAINT lignes_commande_pkey PRIMARY KEY (commande_id, code_ligne);

ALTER TABLE ONLY insert_test.produits_auto
    ADD CONSTRAINT produits_auto_pkey PRIMARY KEY (id);

ALTER TABLE ONLY insert_test.table_vide
    ADD CONSTRAINT table_vide_pkey PRIMARY KEY (id);

ALTER TABLE ONLY insert_test.tout_auto
    ADD CONSTRAINT tout_auto_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tree_test.mesures
    ADD CONSTRAINT mesures_pkey PRIMARY KEY (id, date_mesure);

ALTER TABLE ONLY tree_test.mesures_2024
    ADD CONSTRAINT mesures_2024_pkey PRIMARY KEY (id, date_mesure);

ALTER TABLE ONLY tree_test.mesures_2025
    ADD CONSTRAINT mesures_2025_pkey PRIMARY KEY (id, date_mesure);

CREATE INDEX idx_dossiers_categorie ON ddl_test2.dossiers USING btree (categorie);

COMMENT ON INDEX ddl_test2.idx_dossiers_categorie IS 'Index sur la catégorie';

ALTER INDEX tree_test.mesures_pkey ATTACH PARTITION tree_test.mesures_2024_pkey;

ALTER INDEX tree_test.mesures_pkey ATTACH PARTITION tree_test.mesures_2025_pkey;

CREATE STATISTICS ddl_test2.st_cat_prop (ndistinct, dependencies) ON proprietaire, categorie FROM ddl_test2.dossiers;
ALTER STATISTICS ddl_test2.st_cat_prop SET STATISTICS 200;

COMMENT ON STATISTICS ddl_test2.st_cat_prop IS 'Dépendances et cardinalité catégorie / propriétaire';

CREATE RULE r_interdire_suppression AS
    ON DELETE TO ddl_test2.dossiers DO INSTEAD NOTHING;

COMMENT ON RULE r_interdire_suppression ON ddl_test2.dossiers IS 'Empêche toute suppression directe';

ALTER TABLE ONLY erd_test.employes
    ADD CONSTRAINT employes_departement_id_fkey FOREIGN KEY (departement_id) REFERENCES erd_test.departements(id);

ALTER TABLE ONLY erd_test.employes
    ADD CONSTRAINT employes_manager_id_fkey FOREIGN KEY (manager_id) REFERENCES erd_test.employes(id);

ALTER TABLE ONLY erd_test.taches
    ADD CONSTRAINT fk_taches_projet FOREIGN KEY (projet_tenant_id, projet_code) REFERENCES erd_test.projets(tenant_id, code);

ALTER TABLE ONLY erd_test.profils_employes
    ADD CONSTRAINT profils_employes_employe_id_fkey FOREIGN KEY (employe_id) REFERENCES erd_test.employes(id);

ALTER TABLE ONLY erd_test.projets
    ADD CONSTRAINT projets_responsable_id_fkey FOREIGN KEY (responsable_id) REFERENCES erd_test.employes(id);

ALTER TABLE ONLY erd_test.taches
    ADD CONSTRAINT taches_assignee_id_fkey FOREIGN KEY (assignee_id) REFERENCES erd_test.employes(id);

ALTER TABLE ddl_test2.dossiers ENABLE ROW LEVEL SECURITY;

CREATE POLICY p_ecriture_proprietaire ON ddl_test2.dossiers AS RESTRICTIVE TO postgres USING ((proprietaire = CURRENT_USER)) WITH CHECK ((montant >= (0)::numeric));

COMMENT ON POLICY p_ecriture_proprietaire ON ddl_test2.dossiers IS 'Politique restrictive sur le propriétaire et le montant';

CREATE POLICY p_lecture_public ON ddl_test2.dossiers FOR SELECT USING (true);

CREATE EVENT TRIGGER trg_tree_test_ddl ON ddl_command_end
    WHEN TAG IN ('CREATE TABLE', 'ALTER TABLE')
    EXECUTE PROCEDURE tree_test.fn_audit_ddl();

COMMENT ON EVENT TRIGGER trg_tree_test_ddl IS 'Trigger d''événement de test';


\connect postgres
CREATE EXTENSION IF NOT EXISTS pgagent;

\connect demo

-- Objets du test objects2::integration_tree_objects2_demo (collation, recherche plein texte,
-- publication, souscription).
CREATE SCHEMA tree_test2;
CREATE TABLE tree_test2.articles (id integer PRIMARY KEY, titre text);
CREATE COLLATION tree_test2.fr_ci (provider = icu, locale = 'fr-u-ks-level2', deterministic = false);
CREATE TEXT SEARCH DICTIONARY tree_test2.dict_fr_simple (TEMPLATE = simple, STOPWORDS = french);
CREATE TEXT SEARCH CONFIGURATION tree_test2.cfg_fr_test (COPY = pg_catalog.simple);
ALTER TEXT SEARCH CONFIGURATION tree_test2.cfg_fr_test
    ALTER MAPPING FOR asciiword, word WITH tree_test2.dict_fr_simple;
CREATE TEXT SEARCH PARSER tree_test2.prs_default_test
    (START = prsd_start, GETTOKEN = prsd_nexttoken, END = prsd_end, LEXTYPES = prsd_lextype,
     HEADLINE = prsd_headline);
CREATE TEXT SEARCH TEMPLATE tree_test2.tmpl_simple_test (INIT = dsimple_init, LEXIZE = dsimple_lexize);
CREATE PUBLICATION pub_tree_test2 FOR TABLE tree_test2.articles WITH (publish = 'insert, update');
CREATE SUBSCRIPTION sub_tree_test2
    CONNECTION 'host=127.0.0.1 dbname=demo user=postgres password=secret_sub_test2'
    PUBLICATION pub_tree_test2
    WITH (connect = false, enabled = false, create_slot = false, slot_name = NONE);
