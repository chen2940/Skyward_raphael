#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <sepol/policydb.h>
#include <sepol/policydb/policydb.h>

static int add_service_type(policydb_t *policy, const char *name)
{
    if (hashtab_search(policy->p_types.table, name)) {
        return 0;
    }
    unsigned int index = policy->p_types.nprim;
    if (policy->policy_type != POLICY_KERN || index >= UINT16_MAX) {
        return -1;
    }

    ebitmap_t *types = realloc(policy->type_attr_map, (index + 1) * sizeof(*types));
    if (!types) {
        return -1;
    }
    policy->type_attr_map = types;
    ebitmap_t *attributes = realloc(policy->attr_type_map, (index + 1) * sizeof(*attributes));
    if (!attributes) {
        return -1;
    }
    policy->attr_type_map = attributes;

    type_datum_t *datum = malloc(sizeof(*datum));
    char *key = malloc(strlen(name) + 1);
    ebitmap_t type_map;
    ebitmap_t attribute_map;
    ebitmap_init(&type_map);
    ebitmap_init(&attribute_map);
    if (!datum || !key ||
        ebitmap_set_bit(&type_map, index, 1) < 0 ||
        ebitmap_set_bit(&attribute_map, index, 1) < 0) {
        goto fail;
    }
    type_datum_init(datum);
    datum->flavor = TYPE_TYPE;
    datum->primary = 1;
    datum->s.value = index + 1;
    strcpy(key, name);
    if (hashtab_insert(policy->p_types.table, key, datum) != 0) {
        goto fail;
    }

    types[index] = type_map;
    attributes[index] = attribute_map;
    policy->p_types.nprim++;
    return policydb_index_others(NULL, policy, 0);

fail:
    ebitmap_destroy(&type_map);
    ebitmap_destroy(&attribute_map);
    free(key);
    free(datum);
    return -1;
}

static int allow_recovery(policydb_t *policy, const char *target_name,
                          const char *class_name, const char *permission_name)
{
    const type_datum_t *source = hashtab_search(policy->p_types.table, "recovery");
    const type_datum_t *target = hashtab_search(policy->p_types.table, target_name);
    const class_datum_t *class = hashtab_search(policy->p_classes.table, class_name);
    if (!source || !target || !class || source->s.value > UINT16_MAX ||
        target->s.value > UINT16_MAX || class->s.value > UINT16_MAX) {
        return -1;
    }

    const perm_datum_t *permission = hashtab_search(class->permissions.table, permission_name);
    if (!permission && class->comdatum) {
        permission = hashtab_search(class->comdatum->permissions.table, permission_name);
    }
    if (!permission || !permission->s.value || permission->s.value > 32) {
        return -1;
    }

    avtab_key_t key = {
        .source_type = source->s.value,
        .target_type = target->s.value,
        .target_class = class->s.value,
        .specified = AVTAB_ALLOWED,
    };
    uint32_t permissions = UINT32_C(1) << (permission->s.value - 1);
    avtab_datum_t *existing = avtab_search(&policy->te_avtab, &key);
    if (existing) {
        existing->data |= permissions;
        return 0;
    }
    avtab_datum_t entry = {.data = permissions};
    return avtab_insert(&policy->te_avtab, &key, &entry);
}

int main(void)
{
    sepol_policydb_t *policy = NULL;
    sepol_policy_file_t *stream = NULL;
    int result = EXIT_FAILURE;
    if (sepol_policydb_create(&policy) < 0 || sepol_policy_file_create(&stream) < 0) {
        fputs("Could not allocate Raphael SELinux policy reader\n", stderr);
        goto done;
    }
    sepol_policy_file_set_fp(stream, stdin);
    const char *peripheral_manager = "vendor_per_mgr_service";
    if (sepol_policydb_read(policy, stream) < 0 ||
        add_service_type(&policy->p, peripheral_manager) < 0 ||
        allow_recovery(&policy->p, peripheral_manager, "service_manager", "add") < 0 ||
        allow_recovery(&policy->p, peripheral_manager, "service_manager", "find") < 0) {
        fputs("Could not add the Raphael PeripheralManager SELinux permissions\n", stderr);
        goto done;
    }
    sepol_policy_file_set_fp(stream, stdout);
    if (sepol_policydb_write(policy, stream) < 0 || fflush(stdout) != 0) {
        fputs("Could not write the Raphael SELinux policy\n", stderr);
        goto done;
    }
    result = EXIT_SUCCESS;

done:
    sepol_policy_file_free(stream);
    sepol_policydb_free(policy);
    return result;
}
